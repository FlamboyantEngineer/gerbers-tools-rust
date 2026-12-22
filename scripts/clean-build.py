#!/usr/bin/env python3
"""Run the clean build of the pcb-viewer-rust checkout beside this one, for this checkout."""

import runpy
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT.parent / "pcb-viewer-rust" / "scripts" / "clean-build.py"
if not SCRIPT.is_file():
    sys.exit(f"Build stopped: {SCRIPT} is missing. Clone pcb-viewer-rust next to {ROOT.name}.")
# In this process, so that arguments, signals and the exit code need no forwarding.
runpy.run_path(str(SCRIPT), init_globals={"WORKSPACE": ROOT}, run_name="__main__")
