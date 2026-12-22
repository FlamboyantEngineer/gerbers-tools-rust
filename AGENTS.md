## Local incremental development (PCB suite)

When ../pcb-dev.py is installed, it supersedes the cold-only development
instructions below for local check, build, test, run and Clippy. From this
repository use python ../pcb-dev.py gerber check or python ../pcb-dev.py gerber test.
Group related stages with :::. The libraries share .pcb-cache outside Git.
Use the existing clean-build.py for explicit cold verification, CI and release
gates. Its private target is separate from the incremental cache. Do not run
cargo clean against shared outputs. No automatic retries after a safety error.

# Build instructions

- Use Python 3.11+ and Rust 1.95+ from this repository root. Cargo needs
  `../pcb-viewer-rust/crates/ecad-model`. Read the commands in [README.md](README.md).
- Run every top-level compile, check, test, lint, example, benchmark, release
  and WASM build through `python scripts/clean-build.py` (use `python3` on Linux
  and WSL). It runs the script of the same name in `../pcb-viewer-rust` for this
  checkout; change and test it there. Direct Cargo bypasses cleanup. Only formatting and other
  non-compiling inspections can run directly.
- Run `python scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked`
  for parser verification. This runs both Cargo stages under one lock. Every
  new invocation cleans the private `target` again.
- Wait for conflicting builds to finish. Investigate unknown files, locked
  outputs and redirects before retrying. Never bypass a failed cleanup or
  clean a sibling target. Keep verification reports outside `target`.
- Follow the [code quality rules](https://github.com/FlamboyantEngineer/pcb-viewer-rust/blob/dev/docs/code-quality.md): finished work, comments that give reasons, no hidden
  failures, no copied blocks. Run `python3 scripts/check-slop.py` before every commit; CI runs it too.
- A change of behaviour updates its requirement in [specs/](specs/README.md) in the same pull request.
- Keep fabrication archives, Gerber files, drills, layer stack definitions, reference plots and expected hashes in `tests/fixtures` read-only. Generate job manifests in memory and discard temporary data after failures as well as successful reads.
