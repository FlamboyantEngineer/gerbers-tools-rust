# Gerber Tools Rust

[![CI](https://github.com/FlamboyantEngineer/gerbers-tools-rust/actions/workflows/ci.yml/badge.svg)](https://github.com/FlamboyantEngineer/gerbers-tools-rust/actions/workflows/ci.yml)

A Rust library that reads the files a circuit board is made from: Gerber artwork, Excellon drill
files, IPC-D-356 netlists and ODB++ jobs. It returns one board model with layers, holes, outline and nets,
the same [`ecad-model`](https://github.com/FlamboyantEngineer/pcb-viewer-rust) board that the
KiCad and Altium readers of this family produce, and a list of everything it could not read or had to
guess. It works on bytes in memory, has no unsafe code and also runs in a browser (WebAssembly). It also
writes a layer of any such board as Gerber, and its holes as Excellon.

<img src="docs/images/board-top.webp" width="587" alt="A round clock board and a USB board in one panel, seen from the top: red top copper, blue bottom copper, yellow silkscreen, drill holes and the board edge">

*Ten files, one board: eight Gerber layers and two drill files.*

| | |
| --- | --- |
| <img src="docs/images/copper-bottom.webp" width="400" alt="The bottom copper layer of the same panel, alone: ground areas with traces and drill holes"> | <img src="docs/images/net.webp" width="400" alt="One net in full colour on the dimmed panel: a ring of blue traces on the bottom and short red traces to the pads on the top"> |
| One layer: the bottom copper, seen through the board. | One net. The Gerber files name none; an IPC-D-356 file names one via, and the reader follows the copper through both layers. |
| <img src="docs/images/macros.webp" width="400" alt="Six aperture macro flashes with captions: a rounded rectangle from variables and arithmetic, a thermal, a moire, a disc with a keyhole made with exposure off, turned polygons, and an arrow from a vector line and an outline"> | <img src="docs/images/odb.webp" width="400" alt="A small ODB++ test board: two pads, a trace to a via, a copper area, a slot, a cut-out, silkscreen text and a green inner plane with clearances"> |
| Aperture macros, close up. | The ODB++ test job, with a negative plane, components and nets. |

The panel is the clockblock board by Wiley Cousins, LLC, and its three pictures are under
[CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/). [How the pictures are made](docs/images/README.md).

## What it reads

| Format | Read | Not read |
| --- | --- | --- |
| Gerber RS-274X | All apertures with macros and blocks, regions, arcs, polarity, step and repeat, mirroring, rotation, scaling | Old image transforms (`%MI`, `%IR`, `%AS`), include files |
| Gerber X2 | Layer function, polarity, net names, component pins, pad functions, also as `G04 #@!` comments | Component attributes, X3 components |
| Gerber job (`.gbrjob`) | Files, functions, polarity, layer count, thickness, finish, material stack-up | Design rules |
| Excellon | Holes, `G85` slots, routes with arcs, repeats and patterns, plating, blind and buried spans, undeclared number formats | Mirrored patterns, cutter compensation, canned cycles |
| IPC-D-356, IPC-D-356A | Test points, conductors, outlines, long names; gives nets to the copper, also through vias, and lines up a moved or mirrored netlist | Adjacency and test parameters, turned netlists |
| ODB++ | Folder, `.tgz`, `.tar`, `.zip`; layers, features, standard and own symbols, nets, pads, vias, tracks, zones, components, outline, stack-up | Panels (one step is read), routs as holes, barcodes, own fonts, 3D models |
| Layer names without X2 | KiCad, Altium, Protel, Eagle, OrCAD Layout, plain words | |

A Gerber set gives no pads, tracks or components, only graphics, holes, nets and, where the files or a netlist name
them, the places of component pins. An ODB++ job gives all.

## What it writes

| Format | Written | Not written |
| --- | --- | --- |
| Gerber X2 | One layer of a board: pads as apertures and macros, tracks, arcs, areas with holes, clear objects, outline; file function, polarity, nets, pads and components | Texts and unfilled zones (named in the diagnostics), negative planes that need clearances |
| Excellon | Holes and routed slots, one file for each plating and span, functions of the tools | Job files, drill maps |

## Install

The crate is not on crates.io. It finds the board model in a checkout beside it:

```sh
git clone https://github.com/FlamboyantEngineer/pcb-viewer-rust
git clone https://github.com/FlamboyantEngineer/gerbers-tools-rust
```

```toml
[dependencies]
gerber-tools = { path = "../gerbers-tools-rust" }
ecad-model = { path = "../pcb-viewer-rust/crates/ecad-model" }
```

Rust 1.95 or newer. Three crates come from crates.io: `i_overlay` (polygon operations), `miniz_oxide` (gzip and
ZIP) and `serde_json` (job files). The feature `serde`, off by default, lets a program store or send what a set was read
as, the check of its netlist, the options and the notes, with the board in it. For the board alone the default `serde`
feature of `ecad-model` is enough.

## Use

Read the files of one board. Names matter where the files do not say which layer they are.

```rust
use gerber_tools::{SourceFile, read_set};

let top = "%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X5000000Y2000000D03*M02*";
let drill = "M48\nMETRIC\nT1C0.8\n%\nT1\nX5.0Y2.0\nM30\n";
let design = read_set(&[
    SourceFile { name: "board-F_Cu.gbr", text: top },
    SourceFile { name: "board-PTH.drl", text: drill },
]);
for problem in &design.diagnostics {
    println!("{}: {}", problem.code, problem.message);
}
let board = design.board.unwrap();
assert_eq!((board.graphics.len(), board.holes.len()), (1, 1));
```

Read an ODB++ job.

```rust,no_run
use gerber_tools::odb;

let bytes = std::fs::read("board.tgz").unwrap();
let design = odb::read_archive("board.tgz", &bytes, &odb::Options::default())?;
let board = design.board.unwrap();
println!("{} parts, {} nets", board.components.len(), board.nets.len());
# Ok::<(), gerber_tools::Error>(())
```

Find the boards in a folder, with their job files, and read the first.

```rust,no_run
use ecad_model::files::Folder;
use gerber_tools::{group_files, open_group};

let paths = ["out/amp-job.gbrjob", "out/amp-F_Cu.gbr", "out/amp-B_Cu.gbr", "out/amp-PTH.drl"];
let mut files = Folder::new("");
let groups = group_files(&paths, &mut files);
let opened = open_group(&groups[0], &mut files)?;
let board = opened.design.board.unwrap();
println!("{} copper layers from {} files", board.copper_layer_count, opened.read.len());
# Ok::<(), gerber_tools::Error>(())
```

Say what the names and the files do not: the layer of a file, the number format of a drill file. The result also
tells what each file was read as.

```rust
use ecad_model::Layer;
use gerber_tools::{FileHint, SetOptions, SourceBytes, read_set_with};

let data = b"%FSLAX46Y46*%%MOMM*%%ADD10C,1.6*%D10*X5000000Y2000000D03*M02*";
let ground = FileHint { layer: Some(Layer::Copper(1)), ..FileHint::default() };
let options = SetOptions::default().with_hint("L2_GND.art", ground);
let set = read_set_with(&[SourceBytes { name: "L2_GND.art", data }], &options);
for file in &set.files {
    println!("{}: {:?}", file.name, file.kind);
}
```

To read one format without a board, see the modules `gerber`, `excellon`, `ipc356` and `job`.

## Write files

```rust
use ecad_model::{Board, Layer};
use gerber_tools::write::{Options, drill, drill_sets, layer};

let board = Board::new(2);
let options = Options {
    generator: Some(["Example", "Board maker", "1.0"].map(String::from)),
    ..Options::default()
};
let mut files = vec![("top.gbr".to_owned(), layer(&board, Layer::TOP_COPPER, &options)?)];
for (k, set) in drill_sets(&board).into_iter().enumerate() {
    files.push((format!("holes-{k}.drl"), drill(&board, set, &options)?));
}
for (name, file) in &files {
    println!("{name}: {} objects, {} notes", file.objects, file.diagnostics.len());
}
# Ok::<(), gerber_tools::write::WriteError>(())
```

The caller chooses the unit, the digits, the date and the names of the files. [What is written](specs/WRITE.md).

## Documentation

- [Specification](specs/README.md): what is accepted, how it maps to the board, defaults, limits, and every
  [diagnostic code](specs/DIAGNOSTICS.md).
- API: `python3 scripts/clean-build.py doc --locked --no-deps --open`.
- [CI](.github/workflows/ci.yml) checks format, Clippy, tests, documentation, the WebAssembly build and Rust 1.95.

## Building

### Local development

Run `python ../pcb-dev.py --help` from this checkout. With v2 installed beside
the repositories, use the following commands (`python3` on Linux and WSL).

```sh
python ../pcb-dev.py preview
python ../pcb-dev.py gerber check ::: test
```

The launcher checks disk space and locks the shared `../.pcb-cache` through the
last stage. It reuses compatible Cargo outputs across invocations and supplies
`--locked`. Launcher v2.2 makes both dev and test builds incremental with
`debug = 0`. Use `python ../pcb-dev.py gerber --full-debug test` for breakpoints.
Inspect storage with `python ../pcb-dev.py storage`.
Release settings are unchanged. Only PCB Copilot maintains the
shared cache. If the launcher is absent, explicitly choose the cold workflow
below. Resolve safety errors before retrying.

Run `test --lib fixture_models_are_unchanged ::: test --test input_integrity`
to check the layer stacks, golden hashes and malformed jobs in memory. This
covers the old `probe-stack-hash` check without a scratch Cargo project.
Keep the original probe source and lockfile in `target/evidence`.

The golden test compares one plot at a time. It keeps at most 600 characters
of each mismatched summary for inspection. Both successful and failed probes
leave the fixture set and expected hashes untouched. Run
`python ../pcb-dev.py gerber --preview test` to check the managed paths first.

### Cold verification and CI

Use Rust 1.95 or newer and Python 3.11 or newer. Keep a sibling checkout of
[pcb-viewer-rust](https://github.com/FlamboyantEngineer/pcb-viewer-rust) so Cargo can
resolve `../pcb-viewer-rust/crates/ecad-model`. Run the following commands from
`gerbers-tools-rust`. The build script is a launcher for the one in `pcb-viewer-rust`.

### PowerShell

```powershell
python scripts/clean-build.py --preview build --locked
python scripts/clean-build.py build --locked
python scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked
python scripts/clean-build.py test --locked --test input_integrity
```

### Linux and WSL

```sh
python3 scripts/clean-build.py --preview build --locked
python3 scripts/clean-build.py build --locked
python3 scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked
python3 scripts/clean-build.py test --locked --test input_integrity
```

Each cold invocation starts with a clean local `target`. The script takes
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

at your option. It is written from the Gerber, Excellon, IPC-D-356
and ODB++ specifications and from files other tools write. gerbview was used as a behaviour
reference; no code from it is included.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.

Test files and pictures from others are listed with their licences in [THIRD-PARTY.md](THIRD-PARTY.md).
