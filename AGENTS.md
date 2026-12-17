# Build instructions

- Use Python 3.11+ and Rust 1.95+ from this repository root. Cargo needs
  `../pcb-viewer-rust/crates/ecad-model`. Read the commands in [README.md](README.md).
- Run every top-level compile, check, test, lint, example, benchmark, release
  and WASM build through `python scripts/clean-build.py` (use `python3` on Linux
  and WSL). Direct Cargo bypasses cleanup. Only formatting and other
  non-compiling inspections can run directly.
- Run `python scripts/test_clean_build.py` for cleanup regressions and
  `python scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked`
  for parser verification. This runs both Cargo stages under one lock. Every
  new invocation cleans the private `target` again.
- Wait for conflicting builds to finish. Investigate unknown files, locked
  outputs and redirects before retrying. Never bypass a failed cleanup or
  clean a sibling target. Keep verification reports outside `target`.
- Keep fabrication archives, Gerber files, drills, layer stack definitions, reference plots and expected hashes in `tests/fixtures` read-only. Generate job manifests in memory and discard temporary data after failures as well as successful reads.
