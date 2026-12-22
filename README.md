# Gerber Tools Rust

Reads fabrication outputs into the same `ecad-model` board the KiCad and Altium readers
produce, so the 2D and 3D viewers show a Gerber set like any other board.

- Gerber RS-274X and X2: format and unit commands, standard and macro apertures (with
  variables and expressions), block apertures, step and repeat, regions, arcs in single and
  multi quadrant mode, polarity (clear shapes stay as clear graphics; exposure off inside a
  macro is resolved within the aperture), mirroring, rotation and scaling of apertures, X2 file
  and object attributes (layer function, net names, file polarity), also written as
  `G04 #@!` comments. Draws with obround, polygonal, holed, macro and block apertures
  and arcs with rectangular apertures show the area swept by the transformed aperture.
  The reader reports when the sweep budget of macro and block apertures limits a draw to
  its endpoints.
  A draw with a zero-size aperture carries no image: its path is stored
  not stroked (negative `Stroke.width`), never as a hairline.
- Input is read as bytes: a byte order mark is skipped and nothing outside ASCII can make the
  reader fail. Expansion is bounded (step and repeat, nested blocks, macro expressions, and the
  vertices an image and its macro apertures hold), with a diagnostic when a limit is hit.
  Diagnostics use `gerber.<gerber|drill|layers|netlist>.<name>` codes, one per kind with a
  count (at most eight per code and file when the messages quote the file).
- Excellon drill files: units and zero suppression (with the generator's default and a note
  when undeclared; when such a file's holes fall outside the artwork, the decimal point is
  moved by one or two places to the reading that fits, with a note), tool tables, plating per tool, repeat codes, slots (`G85`), routed lines and
  arcs, and the layer pair of blind and buried drill files. A pair read only from an
  Allegro-style name (`board-1-2.drl`) is kept when the set's copper has both layers, so a
  date or a revision in a name does not add layers. KiCad suffixes such as
  `-front-in1` and `-in2-back` supply the pair when attributes are absent. Gerber X2 drill
  arcs and Excellon routed arcs both become chains of slots. When both files describe
  the same hole or slot on the same copper span, the Excellon entry takes precedence.
- Layer identification from X2 `FileFunction`, then KiCad, Protel/Altium, Eagle and OrCAD
  Layout file names.
  Altium's descriptive `_Copper_Signal_*` files in `Gerber` can be grouped with matching
  drill and testpoint files in the sibling `NC Drill` and `Test Points` directories.
- Gerber job files (`.gbrjob`) with ordered layer functions and companion drills.
  Call `group_files` to discover sets from workspace-relative paths, then `read_group`
  with the documents in one group to load its artwork and drills.
  Use `read_group_with_test_points` to also get the IPC-D-356 points with the
  same net names as the copper, including resolved KiCad X2 abbreviations.
- The outline layer is assembled into board outlines and cut-outs; its drawings stay on the
  board outline layer too. An outline that does not close is reported.
- IPC-D-356 and IPC-D-356A netlists (`.ipc`, `.d356`, `.356`, or any file that reads as one)
  give the copper artwork its nets, so net highlighting and the net checks work on a Gerber-only
  board. The reader joins copper that overlaps or touches on each positive layer (rasterised,
  so clear items erase), joins layers through plated holes, and seeds the islands with the
  netlist's pad and via positions (`317`/`327` records, `NNAME` aliases for long names) and
  conductor vertices (`378`). An island gets a net only when it touches exactly one; more is
  reported as a short. A netlist that is shifted or mirrored against the artwork is lined up
  by matching its points to pads and holes, with a note. `BOARD_EDGE` outlines (`389`) supply
  the board outline when there is no profile layer. `gerber_tools::ipc356::read` gives the
  records themselves (designators, pins, access side, hole sizes). Negative planes get no nets.
  Embedded pads can name an inner layer, and plated slots connect lands at their centre.
  For KiCad artwork with X2 net names, an abbreviated IPC name uses the full X2 spelling
  when the names correspond one-to-one on the same copper. Without X2, names keep the
  spelling available in the IPC file.
- Each copper file gets its own layer; negative planes (`FilePolarity`, `.GP<n>`) are listed
  in `Board::negative_planes`.

- ODB++ jobs (`gerber_tools::odb`): a `.tgz`, `.tar`, `.zip` or an unpacked tree, read from
  memory only (no file system, so it runs on the web), with feature files compressed by gzip
  or Unix `compress` (`features.z`). Contents that do not match their gzip or zip checksum are
  refused, and an archive, like the compressed files of one job together, unpacks to at most
  1 GiB. The matrix gives the layers in stack order (copper,
  mask, paste, silkscreen on the side they lie on, drill and rout layers, documents as user
  layers; misc-context layers are skipped with a note) and negative copper planes. Every
  feature is read (lines, arcs, pads, surfaces, text) with the standard symbols (round,
  square, rectangles with rounded or chamfered corners, ovals, donuts, octagons, hexagons,
  thermals, moiré and more) and user symbols from `symbols/`. `eda/data` gives the nets and
  says which copper is a component pin (a pad of that component, with its drill), a via (a
  via spanning its drill layer), a trace (tracks) or a plane (zones). Components come from
  `comp_+_top`/`comp_+_bot` with their properties, height and package outlines; the board
  outline from the step profile; plating from the drill tool tables; the stack-up from the
  layer attributes. Diagnostics use `odb.<area>.<name>` codes.

```rust
let design = gerber_tools::odb::read_archive("board.tgz", &bytes, &Default::default())?;
```

```rust
let files = vec![gerber_tools::SourceFile { name: "board-F_Cu.gbr", text: &top }, /* ... */];
let design = gerber_tools::read_set(&files);
```

To serialize a parsed board, depend on `ecad-model` directly with its default
`serde` feature. The reader leaves that feature off.

## Building

Use Rust 1.95 or newer and Python 3.11 or newer. Keep a sibling checkout of
[pcb-viewer-rust](https://github.com/FlamboyantEngineer/pcb-viewer-rust) so Cargo can
resolve `../pcb-viewer-rust/crates/ecad-model`. Run the following commands from
`gerbers-tools-rust`. This repository includes its own build script.

### PowerShell

```powershell
python scripts/clean-build.py --preview build --locked
python scripts/clean-build.py build --locked
python scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked
python scripts/clean-build.py test --locked --test input_integrity
python scripts/test_clean_build.py
```

### Linux and WSL

```sh
python3 scripts/clean-build.py --preview build --locked
python3 scripts/clean-build.py build --locked
python3 scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked
python3 scripts/clean-build.py test --locked --test input_integrity
python3 scripts/test_clean_build.py
```

Every top-level compilation starts with a clean local `target`. The script takes
an exclusive lock before cleanup and keeps it through the last stage. Use
`--preview` to inspect the planned cleanup without modifying files. A literal
`:::` separates Cargo stages sharing one cleanup. The Clippy and test command
above reuses its own intermediates. Separate invocations clean again, even for
identical arguments. Finished outputs remain available until the next invocation.

Use the same script for `check`, `run`, `bench`, examples, release builds
(`build --locked --release`) and WebAssembly
(`check --locked --target wasm32-unknown-unknown` with that Rust target installed).
Plain Cargo and IDE tasks that launch Cargo directly bypass cleanup. Configure
compiling tasks to use this script. Formatting alone can use
`cargo fmt --all --check`.

Inherited Cargo output directory settings are ignored. Only the private local
`target` is cleaned. Keep project files and anything you need to retain outside
it. If cleanup is blocked, wait for other builds to finish and inspect the
reported paths before retrying. Compiling this reader as a dependency never
starts cleanup. A standalone build leaves sibling targets alone.

Keep fabrication archives, Gerber files, drills, layer stack definitions, reference plots and expected hashes in `tests/fixtures` read-only. Generate job manifests in memory and discard temporary data after failures as well as successful reads. The
`input_integrity` integration test checks the Gerber and Excellon input hashes after
successful and failed operations.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. This is a clean-room implementation written from file format documentation
and observed file contents; it contains no code from GPL-licensed ECAD libraries.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
