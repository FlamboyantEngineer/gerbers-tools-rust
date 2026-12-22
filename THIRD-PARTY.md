# Third-party material

The source code of the library is original and under the licences in [LICENSE-MIT](LICENSE-MIT) and
[LICENSE-APACHE](LICENSE-APACHE). This file lists what the repository holds from others. None of it is
compiled into the library.

| Files | Origin | Licence |
| --- | --- | --- |
| `tests/fixtures/` (Gerber and Excellon) | [tracespace](https://github.com/tracespace/tracespace), `packages/fixtures/gerbers`. Copyright (c) 2015-present, Michael Cousins and contributors | MIT, text in [tests/fixtures/NOTICE.md](tests/fixtures/NOTICE.md) |
| `docs/images/board-top.webp`, `copper-bottom.webp`, `net.webp` | Pictures drawn by this library from the Gerber files of the clockblock board (www.wileycousins.com, taken from `@tracespace/fixtures` 4.2.7), version 0.2. Copyright 2013 by Wiley Cousins, LLC. Changes: drawn as layers in false colours, one net highlighted | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/); the pictures are under the same licence |
| Three short inputs in unit tests: `repeat_codes_add_holes` (`src/excellon.rs`), `deprecated_image_transforms` (`src/gerber.rs`), `gerber_drill_files_become_holes` (`src/lib.rs`) | Their comments name files of KiCad's `qa/data` folder | Not stated there; KiCad itself is GPL-3.0-or-later. To be confirmed or replaced |

Written for this repository, under its own licences: `tests/ipc356/`, `tests/odb/`, and `macros.gbr` and
`clockblock.ipc` in `docs/images/render/` (the second holds one position on the clockblock board).

## Dependencies

Cargo fetches them; no source is committed here.

| Crate | Use | Licence |
| --- | --- | --- |
| `ecad-model` (pcb-viewer-rust) | The board model | MIT OR Apache-2.0 |
| `i_overlay` | Boolean operations on polygons | MIT OR Apache-2.0; its `i_float`, `i_shape`, `i_key_sort` and `i_tree` MIT |
| `miniz_oxide` | Inflate, for gzip and ZIP | MIT OR Zlib OR Apache-2.0 |
| `serde_json` | Job files | MIT OR Apache-2.0 |
