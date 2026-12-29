# Specifications

Each file specifies one area: what is accepted, how it maps into the board model
([`ecad-model`](https://github.com/FlamboyantEngineer/pcb-viewer-rust/tree/main/crates/ecad-model)),
defaults, limits, diagnostics and known gaps. A requirement has an id, `GT-<AREA>-<n>.<m>`. A
change of behaviour updates its requirement and its tests in the same pull request.

| File | Area | Main tests |
| --- | --- | --- |
| [GERBER.md](GERBER.md) | RS-274X and X2: commands, draws, arcs, regions, step and repeat, attributes | `src/gerber.rs` |
| [APERTURES.md](APERTURES.md) | Standard, macro and block apertures, exposure, sweeps | `src/aperture.rs`, `src/gerber.rs` |
| [EXCELLON.md](EXCELLON.md) | Drill files: formats, tools, slots, routes, plating, layer pairs | `src/excellon.rs`, `src/lib.rs` |
| [LAYERS.md](LAYERS.md) | What a file is, which layer it draws, and how a set becomes a board | `src/layers.rs`, `src/lib.rs` |
| [SETS.md](SETS.md) | What a caller says about the files of a set, and what it learns about each | `tests/set_options.rs` |
| [GROUPS.md](GROUPS.md) | Finding boards among files, job files (`.gbrjob`) | `tests/groups.rs`, `tests/job_files.rs`, `tests/source_files.rs` |
| [NETLIST.md](NETLIST.md) | IPC-D-356 records, and net assignment to copper | `tests/netlist.rs`, `src/netlist.rs` |
| [ODB.md](ODB.md) | ODB++ jobs | `tests/odb.rs`, `src/odb/` |
| [STATISTICS.md](STATISTICS.md) | Areas, drill list, holes to plug, thickness and build of a board | `tests/statistics.rs`, `tests/statistics_parity.rs` |
| [STATISTICS-LAYERS.md](STATISTICS-LAYERS.md) | Supplied, missing and empty layers, contours of the profile, declared and measured size | `tests/statistics_layers.rs` |
| [STATISTICS-NETLIST.md](STATISTICS-NETLIST.md) | Matched points, checked nets, registration and copper with a known net | `tests/statistics_netlist.rs` |
| [STATISTICS-HOLES.md](STATISTICS-HOLES.md) | Holes by file, duplicates and conflicts, and how much of plating, layers and diameters the files state | `tests/statistics_holes.rs` |
| [WRITE.md](WRITE.md) | Writing a layer as Gerber and holes as Excellon | `tests/write.rs` |
| [ARCHIVES.md](ARCHIVES.md) | ZIP, tar, gzip and `compress` | `src/odb/archive.rs`, `tests/odb.rs` |
| [DIAGNOSTICS.md](DIAGNOSTICS.md) | Every diagnostic code, how repeats merge, and every limit | `src/warning.rs` |

## Tested with

The same two- and four-layer boards were exported at both the board and drill origins on Windows 11.

| Tool | Version | Format | Result |
| --- | --- | --- | --- |
| KiCad CLI | 11.0.0-rc1 | ODB++ ZIP and folder | Both forms agreed on 1.6 mm thickness, copper spans and all 14 connected pads per board, including bottom parts at 0°, 30°, 90° and 180°. |
| KiCad CLI | 11.0.0-rc1 | Gerber with and without X2, IPC-D-356A | Net assignments agreed on all 20 and 28 positive copper features. Only the absolute plots needed a netlist shift. |
| KiCad CLI | 11.0.0-rc1 | Excellon | Separate metric and combined inch files agreed on plating, the slot and the blind via span within export precision. |

## Conventions

These hold in every area.

- **GT-CORE-1.1** Everything is read from memory, or from a reader or a source of files that the caller gives. No function opens a file, uses the network or a
  clock, or runs a program; the crate builds for `wasm32-unknown-unknown`.
- **GT-CORE-1.2** Lengths are integer nanometres, Y up. Angles are degrees, counter-clockwise. One
  inch is 25 400 000 nm. Values are rounded to the nearest nanometre.
- **GT-CORE-1.3** Coordinates are clamped to ±100 m (`COORD_LIMIT`), so sums cannot overflow. A
  number that is not finite reads as 0.
- **GT-CORE-1.4** The Gerber, Excellon and IPC-D-356 readers never fail and never panic on input: a
  part that cannot be read is skipped with a diagnostic. Only a group ([GROUPS.md](GROUPS.md)) and an
  ODB++ job ([ODB.md](ODB.md)) with its archive ([ARCHIVES.md](ARCHIVES.md)) can return an error, a
  `gerber_tools::Error`. Its kind is stable; its message is for the user. It converts into a `String`.
- **GT-CORE-1.5** A UTF-8 byte order mark at the start of a file is skipped.
- **GT-CORE-1.6** The result of a set is an `ecad_model::Design` with source format `Gerber`, named
  after the first file; of a job, `OdbPlusPlus`, named as the caller says. Problems are in
  `Design::diagnostics`.
- **GT-CORE-1.7** Gerber and Excellon are also written ([WRITE.md](WRITE.md)), as text in memory. Writing IPC-D-356
  or ODB++ is not supported.
- **GT-CORE-1.8** The feature `serde`, off by default, derives `Serialize` and `Deserialize`, with the names of the
  fields and `snake_case` variants, for the options (`SetOptions`, `odb::Options`, `write::Options`), for `SetRead` with its
  `FileReport`s and `NetlistReport`, for `odb::JobRead`, for `Written`, `DrillSet`, `Warning`, and for the groups, jobs and steps a program
  offers. An option that is missing has its default. To serialise a board alone, depend on `ecad-model` with its
  default `serde` feature.
- **GT-CORE-1.9** Files can be given as they are stored (`SourceBytes`), or as text (`SourceFile`). Text is UTF-8, or Latin-1 when the file is not valid UTF-8, so names that differ in one such
  character stay apart. Nothing copies the whole set.
