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
python3 - <<'PY'
import subprocess, sys, tempfile
from PIL import Image
with tempfile.TemporaryDirectory(prefix="gerber-pictures-") as work:
    subprocess.run(["npm", "pack", "--ignore-scripts", "@tracespace/fixtures@4.2.7"], cwd=work, check=True)
    subprocess.run(["tar", "xzf", "tracespace-fixtures-4.2.7.tgz"], cwd=work, check=True)
    subprocess.run([sys.executable, "../../../scripts/clean-build.py", "run", "--release", "--locked",
                    "--", f"{work}/package/boards/clockblock", work], cwd="render", check=True)
    for name in ["board-top", "copper-bottom", "net", "macros", "odb"]:
        image = Image.open(f"{work}/{name}.png").convert("RGB")
        image.save(f"{name}.webp", lossless=True, method=6)
PY
```
