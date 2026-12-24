#!/usr/bin/env python3
"""Run the clean build of the pcb-viewer-rust checkout beside this one, for this checkout."""

import runpy
import stat
import sys
from pathlib import Path

HERE = Path(__file__).absolute()
# Windows short names expand on resolution. Check for actual redirects first.
for part in reversed((HERE, *HERE.parents)):
    entry = part.lstat()
    if stat.S_ISLNK(entry.st_mode) or getattr(entry, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        sys.exit(f"Build stopped: redirected workspace or viewer runner at {part}.")
ROOT = HERE.resolve(strict=True).parents[1]
SCRIPT = ROOT.parent / "pcb-viewer-rust" / "scripts" / "clean-build.py"
if not SCRIPT.is_file():
    sys.exit(f"Build stopped: {SCRIPT} is missing. Clone pcb-viewer-rust next to {ROOT.name}.")
if SCRIPT.resolve(strict=True) != SCRIPT:
    sys.exit(f"Build stopped: redirected workspace or viewer runner at {HERE} or {SCRIPT}.")
# In this process, so that arguments, signals and the exit code need no forwarding.
runpy.run_path(str(SCRIPT), init_globals={"WORKSPACE": ROOT}, run_name="__main__")
