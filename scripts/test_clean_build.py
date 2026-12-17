#!/usr/bin/env python3
"""Exercise real Cargo using disposable repositories. No project outputs are touched."""

import contextlib
import hashlib
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).with_name("clean-build.py").resolve()
api = runpy.run_path(str(SCRIPT))


def put(path, data="old"):
    path.parent.mkdir(exist_ok=True, parents=True)
    path.write_text(data, encoding="utf8")
    return path


def project(parent, name, dependencies=()):
    root = parent / name
    put(
        root / "Cargo.toml",
        f'[package]\nname="{name}"\nversion="0.1.0"\nedition="2021"\n[dependencies]\n'
        + "".join(f'{d}={{path="../{d}"}}\n' for d in dependencies),
    )
    put(root / "src/lib.rs", "pub fn value() -> u8 { 42 }\n")
    put(
        root / "build.rs",
        r"""
use std::{env,fs,path::Path};
fn main() {
    if let Ok(path) = env::var("TEST_STALE_LIST") {
        for line in fs::read_to_string(path).unwrap().lines() {
            assert!(!Path::new(line).exists(),"stale at compile time: {}",line);
        }
    }
    fs::write("compiler-entered", "yes").unwrap();
}
""",
    )
    shutil.copyfile(SCRIPT, put(root / "scripts/clean-build.py"))
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(
        ["cargo", "generate-lockfile", "--offline"], cwd=root, check=True, timeout=45
    )
    return root


class Cold(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="clean builds ")
        self.addCleanup(temp.cleanup)
        self.parent = Path(temp.name).resolve()
        self.root = project(self.parent, "pcb-copilot")
        self.target = self.root / "target"

    def invoke(self, *args, ok=True, env=None):
        result = subprocess.run(
            [sys.executable, "scripts/clean-build.py", *args],
            cwd=self.root,
            text=True,
            encoding="utf8",
            errors="replace",
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            check=False,
            timeout=180,
            env={**os.environ, **(env or {})},
        )
        self.assertEqual(result.returncode == 0, ok, result.stdout)
        return result.stdout

    def test_preview_consecutive_nested_shared_config_and_protected_outputs(self):
        shared = put(self.parent / "shared dir/debug/never.o")
        put(
            self.root / ".cargo/config.toml",
            f'[build]\ntarget-dir="{shared.parents[1].as_posix()}"\nbuild-dir="{shared.parents[1].as_posix()}"\n',
        )
        originals = [
            shared,
            put(self.root / "dist/PCB Copilot V5.4.exe"),
            put(self.target / "release/old.zip"),
            put(self.target / "reference/.git/config"),
            put(self.target / "port-suites/source.ts"),
            put(self.root / "tests/samples/demo.PcbDoc"),
        ]
        stale = [
            put(self.target / d / "stale.o")
            for d in [
                "debug/deps",
                "debug/incremental",
                "debug/.fingerprint",
                "debug/examples",
                "debug/build",
                "release",
                "doc",
                "tmp",
                "wasm32-unknown-unknown/release",
                "wasm32-wasip2/debug",
                "thumbv8m.main-none-eabi/debug",
                "x86_64-pc-windows-msvc/debug",
                ".pcb-clean/debug",
                "inspector-test/debug",
                "isolated",
                "cleanup-check-ff",
                "release-smoke-ff",
                "opacity-perf-aa/target/debug",
                "viewer-altium-profile-7",
                "viewer-step-profile-8",
                "verify-merge-77",
                "sample-readonly-77",
                "verify-devmerge-diff-ffff",
                "probe-stack-hash-718",
            ]
        ]
        put(self.target / "viewer-step-profile-8/profile-01.log", "evidence")
        put(self.target / "check_palette.rs", "probe")
        stale.append(put(self.target / "check_palette.exe"))
        stale.append(put(self.target / "tmp/roundtrip-123.tmp"))
        marker = put(self.root / "paths", "\n".join(map(str, stale)))
        env = {
            "TEST_STALE_LIST": str(marker),
            "CARGO_TARGET_DIR": str(shared.parents[1]),
            "CARGO_BUILD_BUILD_DIR": str(self.parent / "separate"),
        }
        self.invoke("--preview", "build", "--offline", env=env)
        self.assertTrue(all(p.is_file() for p in stale))
        self.assertFalse((self.root / ".pcb-build.lock").exists())
        for turn in range(2):
            put(stale[0])
            self.invoke(
                "build", "--offline", ":::", "build", "--release", "--offline", env=env
            )
            self.assertFalse(any(p.exists() for p in stale))
            for profile in ["debug", "release"]:
                self.assertTrue(
                    (self.target / profile / "libpcb_copilot.rlib").exists()
                )
            self.assertTrue(all(p.read_text() == "old" for p in originals))
            self.assertFalse((self.parent / "separate").exists())
        self.assertEqual(
            next((self.target / "evidence").rglob("check_palette.rs")).read_text(),
            "probe",
        )
        self.assertEqual(
            next((self.target / "evidence").rglob("profile-01.log")).read_text(),
            "evidence",
        )

    def test_locked_failure_and_redirect_keep_original_bytes(self):
        outside = put(self.parent / "unrelated/stale.o")
        link = self.target / "debug"
        self.target.mkdir()
        if os.name == "nt":
            # Directory junctions require no symlink privilege.
            import _winapi

            _winapi.CreateJunction(str(outside.parent), str(link))
        else:
            link.symlink_to(outside.parent, target_is_directory=True)
        self.invoke("build", "--offline", ok=False)
        self.assertEqual(outside.read_text(), "old")
        self.assertFalse((self.root / "compiler-entered").exists())

    @unittest.skipUnless(os.name == "nt", "Windows file sharing")
    def test_open_artifact_prevents_compilation(self):
        stale = put(self.target / "debug/deps/locked.o")
        with stale.open("rb") as stream:
            self.invoke("check", "--offline", ok=False)
            self.assertEqual(stream.read(), b"old")
            self.assertFalse((self.root / "compiler-entered").exists())
        self.invoke("check", "--offline")
        self.assertTrue((self.root / "compiler-entered").exists())

    def test_unmanaged_cargo_and_managed_locks(self):
        stale = put(self.target / "debug/deps/stale.o")
        for lock in [self.root / ".pcb-build.lock", self.target / "debug/.cargo-lock"]:
            with api["exclusive"](lock, create=True):
                self.invoke("check", "--offline", ok=False)
            self.assertTrue(stale.exists())
        self.assertFalse((self.root / "compiler-entered").exists())

    def test_foreign_host_is_excluded_and_local_stale_marker_recovers(self):
        stale = put(self.target / "debug/stale.o")
        marker = self.root / ".pcb-build.active"
        marker.write_bytes(b"pcb-build-v1 foreign\n")
        self.assertIn("busy", self.invoke("check", "--offline", ok=False))
        self.assertTrue(stale.is_file())
        self.assertFalse((self.root / "compiler-entered").exists())
        marker.write_bytes(f"pcb-build-v1 {sys.platform}\n".encode())
        self.invoke("check", "--offline")
        self.assertFalse(stale.exists() or marker.exists())

    def test_actual_cargo_writer_is_detected(self):
        # This is intentionally unmanaged, simulating an IDE invoking Cargo.
        put(
            self.root / "build.rs",
            """
fn main() {
    std::fs::write("ready", "yes").unwrap();
    for _ in 0..1200 {
        if std::path::Path::new("release-job").exists() {return;}
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("fixture timed out");
}
""",
        )
        env = api["environment"](self.target)
        with subprocess.Popen(
            ["cargo", "build", "--offline"], cwd=self.root, env=env
        ) as child:
            try:
                deadline = time.monotonic() + 120
                while not (self.root / "ready").exists():
                    self.assertTrue(
                        child.poll() is None and time.monotonic() < deadline
                    )
                    time.sleep(0.1)
                stale = put(self.target / "debug/stale.o")
                self.assertIn("busy", self.invoke("check", "--offline", ok=False))
                self.assertTrue(stale.is_file())
            finally:
                put(self.root / "release-job")
                child.wait(timeout=90)
        self.assertEqual(child.returncode, 0)

    def test_docs_examples_and_dependency_builds(self):
        dep = project(self.parent, "library")
        sibling = put(dep / "target/release/sibling.o")
        with (self.root / "Cargo.toml").open("a") as f:
            f.write('library={path="../library"}\n')
        subprocess.run(
            ["cargo", "generate-lockfile", "--offline"], cwd=self.root, check=True
        )
        put(
            self.root / "examples/verify.rs",
            "fn main(){assert_eq!(library::value(),42);}",
        )
        self.invoke(
            "doc",
            "--no-deps",
            "--offline",
            ":::",
            "run",
            "--example",
            "verify",
            "--offline",
        )
        self.assertTrue((self.target / "doc/pcb_copilot/index.html").exists())
        self.invoke("check", "--offline")
        self.assertFalse((self.target / "doc").exists())
        self.assertEqual(sibling.read_text(), "old")

    def test_unknown_input_tracked_artifact_and_overrides(self):
        src = put(self.target / "debug/deps/user.kicad_pcb")
        digest = hashlib.sha256(src.read_bytes()).digest()
        self.invoke("test", ok=False)
        self.assertEqual(hashlib.sha256(src.read_bytes()).digest(), digest)
        tracked = put(self.target / "debug/owned.o")
        subprocess.run(["git", "add", "-f", str(tracked)], cwd=self.root, check=True)
        self.assertIn("tracked", self.invoke("check", ok=False))
        for opt in (
            "--target-dir=../other",
            "--config",
            "--manifest-path",
            "--build-dir",
        ):
            self.assertIn("override", self.invoke("build", opt, ok=False))
        self.assertFalse((self.root / "compiler-entered").exists())

    def test_failed_clean_and_interrupted_resume(self):
        stale = put(self.target / "debug/stale.o")
        original = subprocess.run

        def fault(args, *a, **kw):
            if args[:2] == ["cargo", "clean"]:
                raise subprocess.CalledProcessError(68, args)
            return original(args, *a, **kw)

        module = runpy.run_path(str(self.root / "scripts/clean-build.py"))
        with (
            contextlib.chdir(self.root),
            patch.object(sys, "argv", ["script", "check", "--offline"]),
            patch.object(subprocess, "run", fault),
            self.assertRaises(subprocess.CalledProcessError),
        ):
            module["main"]()
        self.assertFalse(stale.exists())
        self.assertFalse((self.root / "compiler-entered").exists())
        self.assertTrue((self.target / ".pcb-clean/debug/stale.o").exists())
        self.invoke("check", "--offline")
        self.assertFalse((self.target / ".pcb-clean").exists())

    @unittest.skipUnless(
        (SCRIPT.parent.parent / "libraries.dev.json").exists(), "suite controller only"
    )
    def test_suite_preflight_last_failure_overlap_and_shared_results(self):
        roots = api["SUITE"][:-1]
        siblings = [
            project(self.parent, n, () if i == 0 else roots[:1])
            for i, n in enumerate(roots)
        ]
        put(self.root / "libraries.dev.json", "{}")
        with (self.root / "Cargo.toml").open("a") as f:
            for name in roots:
                f.write(f'{name}={{path="../{name}"}}\n')
        subprocess.run(
            ["cargo", "generate-lockfile", "--offline"], cwd=self.root, check=True
        )
        all_roots = siblings + [self.root]
        stale = [put(r / "target/debug/stale.o") for r in all_roots]
        with api["exclusive"](siblings[-1] / ".pcb-build.lock", create=True):
            self.invoke("--suite", "check", "--offline", ok=False)
        bad = put(self.target / "debug/keep.txt")
        self.invoke("--suite", "check", "--offline", ok=False)
        self.assertTrue(all(p.exists() for p in stale))
        bad.rename(self.root / "keep.txt")
        original = subprocess.run

        def fail_last(args, *a, **kw):
            if args[:2] == ["cargo", "clean"] and kw["cwd"] == self.root:
                raise subprocess.CalledProcessError(89, args)
            return original(args, *a, **kw)

        module = runpy.run_path(str(self.root / "scripts/clean-build.py"))
        with (
            contextlib.chdir(self.root),
            patch.object(sys, "argv", ["script", "--suite", "build", "--offline"]),
            patch.object(subprocess, "run", fail_last),
        ):
            with self.assertRaises(subprocess.CalledProcessError) as raised:
                module["main"]()
            self.assertEqual(raised.exception.returncode, 89)
        self.assertFalse(any((r / "compiler-entered").exists() for r in all_roots))
        self.assertTrue((self.target / ".pcb-clean/debug/stale.o").exists())
        for path in stale:
            put(path)
        paths = put(self.root / "paths", "\n".join(map(str, stale)))
        out = self.invoke(
            "--suite", "build", "--offline", env={"TEST_STALE_LIST": str(paths)}
        )
        self.assertTrue(all((r / "compiler-entered").exists() for r in all_roots))
        self.assertTrue(
            all(
                (
                    self.target / "debug" / ("lib" + r.name.replace("-", "_") + ".rlib")
                ).exists()
                for r in all_roots
            )
        )
        self.assertEqual(
            out.count("] cargo clean"), 6
        )  # 5 roots plus the interrupted stage
        self.assertLess(out.index("Verified 5"), out.index("] cargo build"))


if __name__ == "__main__":
    unittest.main(verbosity=2)
