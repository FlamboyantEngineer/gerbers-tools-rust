# Pictures of the README

The library reads the files and `ecad-raster`, from the sibling checkout of pcb-viewer-rust, draws the
boards it returns. `render/` is a crate of its own, so the library does not depend on the renderer.

| Picture | Input |
| --- | --- |
| `board-top.webp`, `copper-bottom.webp` | The clockblock board, `@tracespace/fixtures` 4.2.7 (not committed here) |
| `net.webp` | The same, with [render/clockblock.ipc](render/clockblock.ipc) |
| `macros.webp` | [render/macros.gbr](render/macros.gbr), captions added by the renderer |
| `odb.webp` | [tests/odb/demo](../../tests/odb/demo) |

The first three show a design under CC BY-SA 3.0 and are under that licence themselves, see
[THIRD-PARTY.md](../../THIRD-PARTY.md).

To make them again, on Linux with Node (for `npm pack`) and Python with Pillow, from this folder:

```sh
work=$(mktemp -d)
(cd "$work" && npm pack @tracespace/fixtures@4.2.7 && tar xzf tracespace-fixtures-4.2.7.tgz)
CARGO_TARGET_DIR="$work/target" cargo run --release --locked --manifest-path render/Cargo.toml -- \
    "$work/package/boards/clockblock" "$work"
python3 - "$work" <<'PY'
import sys
from PIL import Image
for name in ["board-top", "copper-bottom", "net", "macros", "odb"]:
    image = Image.open(f"{sys.argv[1]}/{name}.png").convert("RGB")
    image.save(f"{name}.webp", lossless=True, method=6)
PY
```
