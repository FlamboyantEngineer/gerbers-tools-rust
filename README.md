# Gerber Tools Rust

Reads fabrication outputs into the same `ecad-model` board the KiCad and Altium readers
produce, so the 2D and 3D viewers show a Gerber set like any other board.

- Gerber RS-274X and X2: format and unit commands, standard and macro apertures (with
  variables and expressions), block apertures, step and repeat, regions, arcs in single and
  multi quadrant mode, polarity (clear shapes stay as clear graphics), mirroring, rotation and
  scaling of apertures, X2 file and object attributes (layer function, net names).
- Excellon drill files: units and zero suppression, tool tables, plated and non-plated files,
  slots (`G85`) and routed slots.
- Layer identification from X2 `FileFunction`, then KiCad, Protel/Altium and Eagle file names.
- Gerber job files (`.gbrjob`) with ordered layer functions and companion drills.
  Call `group_files` to discover sets from workspace-relative paths, then `read_group`
  with the documents in one group to load its artwork and drills.
- The outline layer is assembled into board outlines and cut-outs.

```rust
let files = vec![gerber_tools::SourceFile { name: "board-F_Cu.gbr", text: &top }, /* ... */];
let design = gerber_tools::read_set(&files);
```

## Building

The format-neutral model lives in
[pcb-viewer-rust](https://github.com/FlamboyantEngineer/pcb-viewer-rust) (`crates/ecad-model`).
pcb-viewer-rust uses SHA-256 git objects, which Cargo cannot fetch as a git dependency, so
the readers use the model from a sibling checkout:

```text
work/
├── pcb-viewer-rust/      # ecad-model, ecad-project, ecad-svg, pcb-scene3d
├── kicad-tools-rust/
├── altium-tools-rust/
└── gerbers-tools-rust/
```

```sh
cargo test
cargo clippy --all-targets
```

Once the crates are published to crates.io the path dependency can become a version
dependency.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option. This is a clean-room implementation written from file format documentation
and observed file contents; it contains no code from GPL-licensed ECAD libraries.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
