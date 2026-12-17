#!/usr/bin/env python3
"""Single cold build entry point. Python 3.11+, no third-party packages."""

import contextlib
import json
import os
import re
import stat
import subprocess
import sys
import time
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SUITE = (
    "pcb-viewer-rust",
    "altium-tools-rust",
    "kicad-tools-rust",
    "gerbers-tools-rust",
    "pcb-copilot",
)
STAGE = ".pcb-clean"
LOCK = ".pcb-build.lock"
ACTIVE = ".pcb-build.active"
META = {
    ".rustc_info.json",
    ".rustdoc_fingerprint.json",
    ".future-incompat-report.json",
    "CACHEDIR.TAG",
}
PROFILES = {"debug", "release", "doc", "tmp", "nextest", "cargo-timings"}
SCRATCH = re.compile(
    r"inspector-test|isolated|(?:release-smoke|cleanup-check|opacity-perf|verify-merge|"
    r"viewer-(?:altium|step)-profile|sample-readonly|verify-devmerge-diff|probe-stack-hash)-[0-9a-f-]+"
)
# Non-Cargo sources from one-off comparison runs are evidence, not compiler output.
# Preserve these separately. Only recognized scratch layouts can use this rule.
PROBE_INPUT = re.compile(
    r"(?:src/|src/step/|canvas/)?(?:main|step|tessellation|binary|compound|lib|pcb|project|"
    r"props|sch|common|sexpr|camera|canvas|selection|capture|expected|fixture|fonts|compare)\.rs|"
    r"Cargo\.(?:toml|lock)|args|scripts/remove-old-release\.ps1|"
    r"(?:first|reopen)\.(?:err|json)|smoke-state\.ron|(?:build|compare|compact|check)(?:-[\w-]+)?\.log"
)
PROBE_FILES = re.compile(
    r"(?:check_palette|inspect_stack_reader|measure_board|measure_stack_view)\.(?:exe|pdb|rs|args)"
)
ARTIFACTS = {
    ".exe",
    ".dll",
    ".pdb",
    ".lib",
    ".exp",
    ".rlib",
    ".d",
    ".rmeta",
    ".o",
    ".obj",
    ".a",
    ".so",
    ".dylib",
    ".wasm",
    ".bc",
    ".bin",
    ".res",
    ".timestamp",
    ".lock",
    ".rlo",
    ".rgu",
    ".rcgu",
    ".profraw",
    ".gcda",
    ".gcno",
    ".def",
    ".dwo",
    ".o.tmp",
    ".dwp",
    ".debug",
    ".ll",
    ".s",
}
# Restrict triple detection to toolchain architecture families. A dashed
# investigation directory is not sufficient evidence of Cargo ownership.
TRIPLE = re.compile(
    r"(?:aarch64|arm(?:64ec|v[0-9][a-z]*)?|i[3-6]86|x86_64|loongarch(?:32|64)|"
    r"nvptx64|powerpc(?:64(?:le)?)?|riscv(?:32|64)[a-z0-9]*|s390x|sparc(?:64|v9)|"
    r"thumbv[0-9][a-z0-9.]+|wasm(?:32|64)(?:v1)?)(?:-[a-zA-Z0-9_.]+){2,}"
    r"|wasm(?:32|64)(?:v1)?-(?:wasi(?:p[0-9]+)?|none)"
)
COMMANDS = {
    "build",
    "check",
    "test",
    "clippy",
    "run",
    "bench",
    "doc",
    "rustdoc",
    "rustc",
    "fix",
    "package",
    "b",
    "c",
    "t",
    "r",
}


class Unsafe(RuntimeError):
    pass


def check(ok, message):
    if not ok:
        raise Unsafe(message)


def info(path):
    """Do not traverse junctions, symlinks or other reparse points."""
    try:
        s = path.lstat()
    except FileNotFoundError:
        return None
    safe_stat(path, s)
    return s


def safe_stat(path, s):
    check(
        not (getattr(s, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)
        and (stat.S_ISREG(s.st_mode) or stat.S_ISDIR(s.st_mode)),
        f"redirect or special file: {path}",
    )


def directory(path):
    s = info(path)
    if s is None:
        return False
    check(
        stat.S_ISDIR(s.st_mode)
        and path.resolve(strict=True) == path
        and not path.is_mount(),
        f"not a private directory: {path}",
    )
    return True


def git(root, *args):
    return subprocess.check_output(
        ["git", "-C", root, *args], text=True, encoding="utf8"
    )


@contextlib.contextmanager
def exclusive(path, *, create=False):
    """Use a nonblocking OS lease, automatically released on exit or a crash."""
    if info(path) is None and not create:
        yield
        return
    try:
        f = path.open("a+b" if create else "r+b")
        try:
            check(os.fstat(f.fileno()).st_nlink == 1, f"shared lock file: {path}")
            f.seek(0)
            if os.name == "nt":
                import msvcrt

                msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BaseException:
            f.close()
            raise
    except OSError as exc:
        raise Unsafe(
            f"busy or inaccessible {path}. Finish the running build or close the owning tool."
        ) from exc
    with f:
        yield


@contextlib.contextmanager
def workspace_lease(root, preview):
    """Windows range locks and WSL flock can both succeed on a shared drive.
    Pair the OS lease with an atomic create visible to both hosts.
    """
    active = root / ACTIVE
    stamp = f"pcb-build-v1 {sys.platform}\n".encode("ascii")
    with exclusive(root / LOCK, create=not preview):
        if info(active) is not None:
            # A same-platform lease cannot still be active while we hold its
            # OS lock. A different host or incomplete marker is ambiguous.
            check(
                not preview
                and active.stat().st_size == len(stamp)
                and active.read_bytes() == stamp,
                f"busy or interrupted build at {active}. Check the owning host before retrying.",
            )
            active.unlink()
        if preview:
            yield
            return
        try:
            with active.open("xb") as f:
                f.write(stamp)
        except FileExistsError as exc:
            raise Unsafe(f"busy workspace: {root}") from exc
        try:
            yield
        finally:
            if info(active) is not None and active.read_bytes() == stamp:
                active.unlink()


def environment(output):
    env = os.environ.copy()
    # Override both user config and inherited shared caches for clean AND build.
    for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
        env[key] = str(output)
    return env


def command(root, output, args, *, cwd=None, capture=False):
    cmd = ["cargo", *args]
    if capture:
        return subprocess.check_output(
            cmd, cwd=cwd or root, env=environment(output), text=True, encoding="utf8"
        )
    print(f"[{root.name}]", *cmd, flush=True)
    subprocess.run(cmd, cwd=cwd or root, env=environment(output), check=True)


def metadata(root, output):
    data = json.loads(
        command(
            root,
            output,
            ["metadata", "--no-deps", "--format-version", "1", "--offline", "--locked"],
            capture=True,
        )
    )
    check(
        Path(data["workspace_root"]).resolve() == root,
        f"wrong workspace root for {root}",
    )
    for key in ("target_directory", "build_directory"):
        check(
            Path(data.get(key, output)).resolve() == output,
            f"unverified {key} for {root}",
        )
    return data


def workspace_paths(suite):
    if not suite:
        return [ROOT]
    check((ROOT / "libraries.dev.json").is_file(), "run --suite from pcb-copilot")
    roots = [ROOT.parent / name for name in SUITE[:-1]] + [ROOT]
    check(
        len({os.path.normcase(str(p.resolve())) for p in roots}) == len(SUITE),
        "duplicate suite root",
    )
    return roots


def dependency_order(workspaces):
    # Cargo expands workspace-inherited and target-specific dependencies here.
    packages = {
        Path(p["manifest_path"]).parent.resolve(): root
        for root, data in workspaces.items()
        for p in data["packages"]
    }
    edges = {root: set() for root in workspaces}
    for root, data in workspaces.items():
        for pkg in data["packages"]:
            for dep in pkg["dependencies"]:
                if dep.get("path"):
                    other = packages.get(Path(dep["path"]).resolve())
                    if other and other != root:
                        edges[root].add(other)
    if len(edges) > 1:
        check(
            edges[ROOT] == set(workspaces) - {ROOT},
            "PCB suite manifests do not match sibling checkouts",
        )
    done = []
    while edges:
        ready = [r for r, deps in edges.items() if deps.issubset(done)]
        check(ready, "cycle in workspace dependencies")
        for r in ready:
            done.append(r)
            del edges[r]
    return done


def generated(rel, path):
    name, suffix = rel.name, rel.suffix.lower()
    paths = rel.parts
    if name in META or name in {
        ".cargo-lock",
        ".cargo-artifact-lock",
        ".cargo-build-lock",
    }:
        return True
    if re.fullmatch(r"tmp/roundtrip-[0-9]+\.tmp", rel.as_posix()):
        return True
    if suffix == ".exe" and (
        re.search(r"(?:installer|setup|uninstall|portable)", name, re.IGNORECASE)
        or re.fullmatch(r"PCB Copilot V[0-9.]+\.exe", name)
    ):
        return False
    if suffix in ARTIFACTS or re.fullmatch(r"lib.*\.so(?:\.\d+)+", name):
        return True
    if "cargo-timings" in paths:
        return re.fullmatch(r"cargo-timing[\w.-]*\.html", name)
    if "doc" in paths:
        if "static.files" in paths and re.fullmatch(
            r"(?:[\w.-]*LICENSE[\w.-]*|COPYRIGHT)-[a-f0-9]{8}\.(?:txt|md)", name
        ):
            return True
        return suffix in {
            ".html",
            ".js",
            ".css",
            ".woff",
            ".woff2",
            ".svg",
            ".png",
            ".ico",
            ".ttf",
        } or name in {".lock", "COPYRIGHT.txt", "LICENSE-APACHE.txt", "LICENSE-MIT.txt"}
    if "build" in paths or ".fingerprint" in paths:
        if suffix in {".json", ".expr", ".rs", ".h"}:
            return (suffix == ".json" or "out" in paths) and any(
                re.search(r"(?:^|-)[a-f0-9]{16}$", part) for part in paths
            )
        if not suffix and re.fullmatch(
            r"(?:output-|dep-)?(?:test-|lib-|bin-|build-|run-|doc-|example-|bench-).*|"
            r"stderr|stdout|root-output|invoked|.*-[0-9a-f]{16}",
            name,
        ):
            return True
    if not suffix:
        # Native ELF/Mach-O executables have no extension.
        with path.open("rb") as f:
            return f.read(4) in (b"\x7fELF", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe")
    return False


def check_mounts(target):
    # is_mount cannot detect a same-device bind mount on Linux. Reject all
    # nested mounts before a walk, including mounts on individual files.
    if sys.platform.startswith("linux"):
        with Path("/proc/self/mountinfo").open(
            encoding="utf8", errors="surrogateescape"
        ) as mounts:
            for entry in mounts:
                field = entry.split(" ")[4]
                mount = Path(
                    re.sub(r"\\([0-7]{3})", lambda m: chr(int(m[1], 8)), field)
                )
                check(
                    not mount.is_relative_to(target),
                    f"mount under build outputs: {mount}",
                )


def scan(folder):
    """Walk only validated directory entries. scandir uses NTFS enumeration data."""
    with os.scandir(folder) as entries:
        for e in entries:
            path = Path(e.path)
            s = e.stat(follow_symlinks=False)
            safe_stat(path, s)
            if stat.S_ISDIR(s.st_mode):
                check(
                    e.name.lower()
                    not in {
                        ".git",
                        ".cargo",
                        "node_modules",
                        "fixtures",
                        "goldens",
                        "baselines",
                        "samples",
                        "reference",
                        "vendor",
                        "registry",
                    },
                    f"protected directory {path}",
                )
                if os.name != "nt":
                    check(not path.is_mount(), f"mounted directory {path}")
                yield from scan(path)
            else:
                yield path, s.st_size


def managed_names(root):
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf8"))
    names = PROFILES | (set(manifest.get("profile", {})) - {"dev", "bench", "test"})
    return names | META


def probe_lock(path):
    if path.name in {".cargo-lock", ".cargo-artifact-lock", ".cargo-build-lock"}:
        with exclusive(path):
            pass


class Plan:
    def __init__(self, root):
        self.root = root
        self.target = root / "target"
        self.stage = self.target / STAGE
        self.names = managed_names(root)
        self.items = []
        self.keep = []
        self.size = 0

    def classify(self, path, size, base, recovery):
        rel = path.relative_to(base)
        scratch = SCRATCH.fullmatch(rel.parts[0])
        keep = False
        if scratch and "target" not in rel.parts:
            tail = Path(*rel.parts[1:]).as_posix()
            if (
                PROBE_INPUT.fullmatch(tail)
                or path.suffix == ".log"
                or re.fullmatch(
                    r"connector-demo/connector-demo\.kicad_(?:pro|pcb)", tail
                )
            ):
                keep = True
            elif re.fullmatch(r"dist/PCB Copilot V\d+\.\d+\.exe", tail):
                # This is an old locked-release simulation. Do not delete any
                # potential deliverable, including in a simulation directory.
                keep = True
        if PROBE_FILES.fullmatch(str(rel)) and path.suffix in {".rs", ".args"}:
            keep = True
        if keep:
            check(not recovery, f"unexpected input in interrupted cleanup: {path}")
            self.keep.append((path, rel))
        else:
            check(
                generated(rel, path),
                f"unrecognized build content: {path}. Move it to safety first.",
            )
            probe_lock(path)
            self.size += size

    def inspect(self, folder, recovery=False):
        if not directory(folder):
            return
        check_mounts(folder)
        for path in sorted(folder.iterdir()):
            name = path.name
            s = info(path)
            if name == STAGE and not recovery:
                self.inspect(path, True)
                continue
            if (
                name not in self.names
                and not (stat.S_ISDIR(s.st_mode) and TRIPLE.fullmatch(name))
                and not SCRATCH.fullmatch(name)
                and not PROBE_FILES.fullmatch(name)
            ):
                # target also holds reference checkouts, suites and evidence.
                # Those are separate from Cargo outputs and never walked.
                check(not recovery, f"unexpected staging entry {path}")
                if stat.S_ISDIR(s.st_mode):
                    check(
                        name
                        in {
                            "reference",
                            "port-suites",
                            "evidence",
                            "criterion",
                            "package",
                            "package-cache",
                        },
                        f"unknown output directory {path}. Inspect it before building.",
                    )
                else:
                    check(
                        path.suffix.lower()
                        in {
                            ".log",
                            ".png",
                            ".err",
                            ".json",
                            ".jsonl",
                            ".ron",
                            ".py",
                            ".rs",
                            ".rsp",
                            ".manifest",
                            ".ps1",
                            ".zip",
                            ".svg",
                            ".csv",
                        },
                        f"unknown target file {path}",
                    )
                continue
            # Previously distributed installers can live directly inside
            # release. Keep them in place, and stage only the other children.
            entries = [path]
            if name == "release" and not recovery and directory(path):
                entries = []
                for member in path.iterdir():
                    m = info(member)
                    if stat.S_ISREG(m.st_mode) and member.suffix.lower() in {
                        ".zip",
                        ".msi",
                        ".msix",
                    }:
                        continue
                    entries.append(member)
            for entry in entries:
                s = info(entry)
                if stat.S_ISDIR(s.st_mode):
                    for child, n in scan(entry):
                        self.classify(child, n, folder, recovery)
                else:
                    self.classify(entry, s.st_size, folder, recovery)
                if not recovery and not (self.keep and self.keep[-1][0] == entry):
                    self.items.append(entry)

    def preflight(self):
        for key in ("CARGO_HOME", "RUSTUP_HOME", "HOME", "USERPROFILE"):
            if os.environ.get(key):
                check(
                    not Path(os.environ[key]).resolve().is_relative_to(self.target),
                    f"{key} points inside target",
                )
        self.inspect(self.target)
        # Check Cargo's effective isolated clean destination before moving even
        # one file. Do not trust configuration, environment or a redirect.
        metadata(self.root, self.stage)
        for item in self.items:
            print("  clean", item)
        if self.keep:
            print(
                f"  preserve {len(self.keep)} investigation inputs and logs under target/evidence"
            )
        print(f"  {self.root.name}: {self.size:,} disposable bytes", flush=True)

    def clean(self):
        start = time.monotonic()
        self.target.mkdir(exist_ok=True)
        directory(self.target)
        if self.keep:
            evidence = self.target / "evidence"
            evidence.mkdir(exist_ok=True)
            directory(evidence)
            batch = evidence / str(time.time_ns())
            batch.mkdir()
            for src, rel in self.keep:
                dst = batch / rel
                dst.parent.mkdir(parents=True, exist_ok=True)
                src.rename(dst)
        # A previous interrupted clean may already own some of these names.
        if directory(self.stage):
            self.discard()
        self.stage.mkdir()
        for src in self.items:
            dst = self.stage / src.relative_to(self.target)
            dst.parent.mkdir(exist_ok=True)
            src.rename(dst)
        self.discard()
        print(
            f"{self.root}: cleaned {self.size:,} bytes in {time.monotonic() - start:.2f}s",
            flush=True,
        )

    def discard(self):
        directory(self.stage)
        # Revalidate after moving. A concurrently added redirect or source must
        # not be handed to Cargo even if it arrived after the initial walk.
        Plan(self.root).inspect(self.stage, True)
        tag = self.stage / "CACHEDIR.TAG"
        if info(tag) is None:
            with tag.open("xb") as f:
                f.write(b"Signature: 8a477f597d28d172789f06886806bc55\n")
        command(
            self.root,
            self.stage,
            ["clean", "--offline", "--target-dir", str(self.stage)],
        )
        check(info(self.stage) is None, f"Cargo left staged outputs in {self.stage}")

    def verify(self):
        remaining = Plan(self.root)
        remaining.inspect(self.target)
        check(
            not remaining.items and info(self.stage) is None,
            f"outputs remain in {self.target}: {remaining.items}. Check for an unmanaged build.",
        )


def parse(args):
    preview = suite = False
    while args and args[0] in ("--preview", "--suite"):
        option = args.pop(0)
        preview |= option == "--preview"
        suite |= option == "--suite"
    if not args:
        args = ["build"]
    stages = [[]]
    for token in args:
        if token == ":::":
            stages.append([])
        else:
            stages[-1].append(token)
    for stage in stages:
        check(stage, "empty stage")
        if stage[0] in ("windows", "web"):
            check(
                not suite and (ROOT / "scripts" / "package_build.py").is_file(),
                "packaging is app-only",
            )
            check(
                set(stage[1:])
                <= (
                    {"--offline", "--mcp", "--verify"}
                    if stage[0] == "windows"
                    else {"--offline", "--verify"}
                ),
                "invalid package options",
            )
            continue
        check(
            stage[0] in COMMANDS,
            "expected a Cargo build, check, test, clippy, run, doc or bench command",
        )
        flags = stage[: stage.index("--")] if "--" in stage else stage
        if stage[0] in ("rustc", "rustdoc") and "--" in stage:
            for option in stage[stage.index("--") + 1 :]:
                check(
                    not option.startswith(
                        ("-o", "--out-dir", "--emit", "-Cincremental=")
                    ),
                    f"compiler output override is not allowed: {option}",
                )
        for flag in flags:
            check(
                not flag.startswith(
                    (
                        "--config",
                        "--manifest-path",
                        "--target-dir",
                        "--build-dir",
                        "--artifact-dir",
                        "--out-dir",
                        "-Z",
                        "--lockfile-path",
                        "--profile-dir",
                    )
                ),
                f"output or workspace override is not allowed: {flag}",
            )
    return preview, suite, stages


def main():
    start = time.monotonic()
    preview, suite, stages = parse(sys.argv[1:])
    roots = workspace_paths(suite)
    for root in roots:
        check(directory(root) and info(root / "Cargo.toml"), f"missing checkout {root}")
        check(
            Path(git(root, "rev-parse", "--show-toplevel").strip()).resolve() == root,
            f"not a workspace checkout: {root}",
        )
        check(
            "{" not in str(root) and "}" not in str(root),
            f"Cargo template in root: {root}",
        )
        check(
            not git(root, "ls-files", "--", "target", LOCK, ACTIVE),
            f"tracked build files in {root}",
        )
        if info(root / "target"):
            directory(root / "target")
            directory(root / "target" / STAGE)
    cwd = Path.cwd().resolve()
    if suite:
        check(cwd == ROOT, "invoke suite at the PCB Copilot root")
    else:
        check(
            cwd.is_relative_to(ROOT) and not cwd.is_relative_to(ROOT / "target"),
            "run inside this workspace, outside target",
        )
    with contextlib.ExitStack() as locks:
        for root in sorted(roots, key=lambda r: os.path.normcase(str(r))):
            locks.enter_context(workspace_lease(root, preview))
        order = dependency_order(
            {root: metadata(root, root / "target") for root in roots}
        )
        plans = [Plan(root) for root in order]
        for plan in plans:
            print("Preflight", plan.root, flush=True)
            plan.preflight()
        if preview:
            print(
                f"Preview only, {time.monotonic() - start:.2f}s. No build or clean performed."
            )
            return
        for plan in plans:
            plan.clean()
        for plan in plans:
            plan.verify()
        print(
            f"Verified {len(plans)} workspace(s), reclaimed {sum(p.size for p in plans):,} bytes "
            f"in {time.monotonic() - start:.2f}s",
            flush=True,
        )
        # One private Cargo output per suite. All participants are under lease.
        # Standalone dependency builds never run sibling cleanup.
        output = ROOT / "target"
        for root in order:
            for stage in stages:
                if stage[0] in ("windows", "web"):
                    sys.dont_write_bytecode = True
                    from package_build import package

                    package(
                        root,
                        stage,
                        lambda args, workspace=root: command(workspace, output, args),
                    )
                else:
                    command(root, output, stage, cwd=root if suite else cwd)
        print(f"Completed in {time.monotonic() - start:.2f}s", flush=True)


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as exc:
        print(f"Build stopped: {exc}", file=sys.stderr)
        sys.exit(exc.returncode if exc.returncode > 0 else 128 - exc.returncode)
    except (RuntimeError, OSError, ValueError) as exc:
        print(f"Build stopped: {exc}", file=sys.stderr)
        sys.exit(1)
