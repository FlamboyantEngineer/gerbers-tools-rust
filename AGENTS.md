# Build instructions

- Use Python 3.11+ and Rust 1.95+ with `../pcb-viewer-rust` beside this checkout.
  See [README.md](README.md). Use `python3` on Linux and WSL.
- Check `python ../pcb-dev.py --help` for v2 and the `gerber` alias. For ordinary
  development use `python ../pcb-dev.py gerber check ::: test`.
  Keep related stages together. Only PCB Copilot maintains the launcher and
  `../.pcb-cache`. Never run `cargo clean` against shared outputs.
- For CI, a release gate or explicit fallback when the launcher is absent, use
  `python scripts/clean-build.py`. It passes `WORKSPACE` to the sibling viewer
  runner with `runpy` and cleans this checkout's private `target` once per call.
  Use `--preview` before the first stage to inspect the plan. Never fall back
  after a failed safety check. Direct Cargo is for formatting and inspection only.
- Run `python scripts/clean-build.py clippy --locked --all-targets -- -D warnings ::: test --locked`
  for cold parser verification under one lock.
- Wait for conflicting builds to finish. Investigate unknown files, locked
  outputs and redirects before retrying. Never bypass a failed cleanup or
  clean a sibling target. Keep verification reports outside `target`.
- Follow the [code quality rules](https://github.com/FlamboyantEngineer/pcb-viewer-rust/blob/dev/docs/code-quality.md): finished work, comments that give reasons, no hidden
  failures, no copied blocks. Run `python3 scripts/check-slop.py` before every commit; CI runs it too.
- A change of behaviour updates its requirement in [specs/](specs/README.md) in the same pull request.
- Keep fabrication archives, Gerber files, drills, layer stack definitions, reference plots and expected hashes in `tests/fixtures` read-only. Generate job manifests in memory and discard temporary data after failures as well as successful reads.

Keep `probe-stack-hash` checks in the in-memory golden tests. Preserve original probe sources and hashes.
Compare each plot as it is parsed. Retain only bounded mismatch diagnostics
through the end of the run. Do not write new summaries over fixture files.

## Local storage

Local launcher v2.2 runs incremental dev and test builds without debugging symbols.
Use `python ../pcb-dev.py gerber --full-debug test` for breakpoints.
Inspect `python ../pcb-dev.py storage` or `python ../pcb-dev.py doctor` for cache
pressure. Keep the managed lease through all consumers. Use the normal launcher
for linked checkouts. Reserve private cold builds for explicit verification or CI.
