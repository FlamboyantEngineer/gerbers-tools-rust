# Groups and job files

Code: `src/groups.rs`, and `src/job.rs` for job files alone. `group_files` finds the boards among many paths;
`open_group` reads one of them from a source of files and `read_group` from memory. `open_group_with` is
[SETS.md](SETS.md).

## GT-GROUP-1 Paths

- **1.1** Paths are those of the caller: relative or absolute, with `/` or `\` between folders, also with a drive.
  They are compared without empty and `.` parts and come back as they were given. Two spellings of one path are one
  file, by its first spelling. The same comparison identifies a job when opening it. The filesystem root
  and the current folder are separate folders. A `..` stays as it is.
- **1.2** Files count by extension only: Gerber, drill, netlist and job extensions (`src/layers.rs`). A `txt`
  file counts only beside artwork of the same board name. `group_files_with` lets a caller exclude known
  non-drills from this inference while keeping explicit file functions. `group_files` asks its source for job files and
  opens nothing else.
- **1.3** The board name of a file is its name without the part that names a layer (also in words, as
  `copper_top` or `solder_mask_bottom`, GT-LAYER-3.5), plating, a drill layer
  pair, KiCad's name of a layer of closed vias (`-filling-front-back`, `-plugging-front`),
  `-job`, or Altium's `Fabrication Testpoint Report for`. Case does not matter. A drill file whose whole name is that of some artwork keeps its digits (`amp_1_2.drl`).
  The parts of a drill name come off one by one (`amp-RoundHoles-Plated`, `amp-PTH-1-2`) until artwork in the
  folder has the name. This includes the first plating word. For example, `amp-PTH.drl` and
  `amp-PTH-drl.gbr` join `amp-PTH-F_Cu.gbr` when present, otherwise `amp-F_Cu.gbr` when present. An image extension also identifies the layer, so
  `amp-PTH.gtl` keeps the plating word as part of the board name. A file named after its layer only (`copper_top.gbr`, `profile.gbr`, `drill_1_16.xln`) has no
  board name.

## GT-GROUP-2 Loose files

- **2.1** Files of one folder that no job claims form one group, unless two or more board names in it have
  more than one file each: then each name forms a group, and the files without a board name form one.
- **2.2** A group takes the board name, or, when it holds several names or several files without one, the folder's (`Gerbers` at the root).
- **2.3** A netlist joins the group of its name, else the only group of a folder without job files, else it
  stands alone. As for drills, an exact match takes precedence when the name ends in a layer or plating
  word. For example, `amp-PTH.ipc` joins `amp-PTH.gtl` even when `amp.gtl` is present.
- **2.4** Drill files in a folder `NC Drill` and netlists in `Test Points` join the artwork of the same name in
  the folder `Gerber` beside them, when only one such folder has it.
- **2.5** Groups come sorted by the path of their first file.

## GT-GROUP-3 Job files

- **3.1** A `.gbrjob` file is JSON, in UTF-8 or Latin-1 (GT-CORE-1.9). Read are `FilesAttributes[].Path`, `FileFunction` (a string or a list of
  strings), `FilePolarity`, and `GeneralSpecs.LayerNumber`, `BoardThickness` (mm, above 0 and below 1000),
  `Size.X` and `Size.Y` (mm, both above 0 and below 100 000)
  and `Finish`, `MaterialStackup` (GT-LAYER-5.3) and `Header.GenerationSoftware`. The rest is ignored, `DesignRules`
  too. `job::read` gives all this without a board.
- **3.2** A `Path` is taken from the job's folder; `..` works inside the given files. An absolute path, or
  one with `:`, is not followed. An entry with a `FileFunction` may name a file with any extension. Case is ignored when that leaves one file. An entry whose file is missing,
  or may not be followed, is left out with `gerber.layers.missing-file`, which names it and its file function; at most
  8 are named, and the last counts the rest. Their paths are among `Loaded::missing`, except those not followed. An
  entry without a file function whose extension is of no fabrication file (1.2), such as a readme, does not count.
- **3.3** The documents of the group are the job file, its files in order, then the drill files and netlists
  of the same board name in its folder. The longest matching name among the jobs and artwork in that
  folder decides which jobs take each companion. A job also counts under the board names of its listed
  files, even when those files live elsewhere. A netlist of another name is taken only if the job
  lists no netlist and the folder has no other netlist, job, loose artwork or loose drill set.
  A listed netlist still counts when missing. This also applies when opening a job directly.
- **3.4** Jobs may share files. A job that cannot be read is a group of its own, so that opening it shows why.

## GT-GROUP-4 Reading

- **4.1** The first document is the job file, if there is one. Then its files are read with the functions and
  polarity it gives, after the files' own attributes (GT-LAYER-2.1). Without a job file the documents are
  read as a set.
- **4.2** Errors: no documents (`Error::NoFiles`); a job file that is not first (`MisplacedJob`); a job that is
  not JSON, has no `FilesAttributes` list, or none of whose files is given (`Manifest`, with the path and a `JobProblem`). `open_group` also has those of 4.5.
- **4.3** Two loose documents of one name given to `read_group` are two files.
  A job file selects a path once, using its first spelling (1.1), even when given the documents directly.
- **4.4** `open_group` reads the documents from an `ecad_model::files::SourceFiles`, one after another, and keeps none of
  them, except a drill file that does not declare its format. The design is that of `read_group`. With it come the
  documents that were read and those that were missing or unreadable.
- **4.5** There, a document that is missing or cannot be read is left out with the error
  `gerber.layers.unreadable-file`, which says why. When it is the job file, or when no document can be read, the
  group is an error (`Unreadable`, with the path, the kind of I/O error and the reason of each).
