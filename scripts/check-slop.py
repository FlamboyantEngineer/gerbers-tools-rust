#!/usr/bin/env python3
"""Run the code quality checks of the pcb-viewer-rust checkout beside this one on this checkout."""

import runpy
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT.parent / "pcb-viewer-rust" / "scripts" / "check-slop.py"
if not SCRIPT.is_file():
    sys.exit(f"{SCRIPT} is missing. Clone pcb-viewer-rust next to {ROOT.name}.")
runpy.run_path(str(SCRIPT), init_globals={"WORKSPACE": ROOT}, run_name="__main__")
