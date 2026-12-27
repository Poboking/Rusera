#!/usr/bin/env python3
"""Regenerate the M3 exec-oracle vectors (fixtures/kernel-vectors/exec-m3).

The vector definitions live in the JVM testkit:
  core-vm-testkit/src/jvmMain/kotlin/com/rusera/port/kernel/ExecVectorsCapture.kt
This script only runs that capture object with no arguments other than --out-dir,
twice (into the output directory and into a fresh temporary directory), and verifies
that both trees are byte-identical. The tree digest is sha256 over lines
  "<relative/posix/path>\\t<size>\\t<sha256>\\n"  sorted by path.

Usage (from anywhere):
  python tools/kernel-oracle/gen_exec_vectors.py
  python tools/kernel-oracle/gen_exec_vectors.py --build      # run Gradle first
  python tools/kernel-oracle/gen_exec_vectors.py --out-dir <dir> --lib-dir <dir>

The --build path runs `gradlew.bat --configure-on-demand :tools:vmdbg:installDist
:core-vm-testkit:jvmJar` (shared Gradle gate is the caller's responsibility; on the
burn fleet pass through burn_gradle.ps1 instead). Without --build the script only
needs an existing lib dir containing core-vm-testkit*.jar.
"""
from __future__ import annotations

import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]  # <wt>/workspace-android
CAPTURE_CLASS = "com.rusera.port.kernel.ExecVectorsCapture"


def find_java() -> str:
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        exe = Path(java_home) / "bin" / ("java.exe" if os.name == "nt" else "java")
        if exe.is_file():
            return str(exe)
    found = shutil.which("java")
    if found:
        return found
    raise SystemExit("java not found (set JAVA_HOME or put java on PATH)")


def find_java_c(message: str) -> None:
    print(f"exec-oracle: {message}", file=sys.stderr)


def check_lib_dir(lib_dir: Path) -> None:
    if not lib_dir.is_dir():
        find_java_c(f"lib dir missing: {lib_dir}")
        find_java_c("build first: gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar")
        raise SystemExit(2)
    jars = sorted(lib_dir.glob("core-vm-testkit*.jar"))
    if not jars:
        find_java_c(f"lib dir has no core-vm-testkit*.jar: {lib_dir}")
        find_java_c("build first: gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar")
        raise SystemExit(2)


def maybe_build(project: Path) -> int:
    if os.name == "nt":
        launcher = project / "gradlew.bat"
    else:
        launcher = project / "gradlew"
    if not launcher.is_file():
        find_java_c(f"gradle launcher missing: {launcher}")
        return 2
    cmd = [str(launcher), "--configure-on-demand", ":tools:vmdbg:installDist", ":core-vm-testkit:jvmJar"]
    print("exec-oracle: building:", " ".join(cmd))
    proc = subprocess.run(cmd, cwd=str(project))
    return proc.returncode


def run_capture(java: str, classpath: str, out_dir: Path, timeout: int) -> tuple[int, str, str]:
    cmd = [
        java, "-Xmx1g",
        "-Dfile.encoding=UTF-8",
        "-Dsun.stdout.encoding=UTF-8",
        "-Dsun.stderr.encoding=UTF-8",
        "-cp", classpath,
        CAPTURE_CLASS,
        "--out-dir", str(out_dir),
    ]
    proc = subprocess.run(cmd, capture_output=True, timeout=timeout)
    return proc.returncode, proc.stdout.decode("utf-8", "replace"), proc.stderr.decode("utf-8", "replace")


def file_sha(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def tree_digest(root: Path) -> tuple[str, dict[str, str]]:
    """Per-file sha map and one tree sha (path\\tsize\\tsha\\n, sorted by posix rel path)."""
    entries: dict[str, str] = {}
    for path in sorted(root.rglob("*")):
        if path.is_file():
            rel = path.relative_to(root).as_posix()
            entries[rel] = file_sha(path)
    lines = []
    for rel in sorted(entries):
        size = (root / rel).stat().st_size
        lines.append(f"{rel}\t{size}\t{entries[rel]}\n")
    tree = hashlib.sha256("".join(lines).encode("utf-8")).hexdigest()
    return tree, entries


def main() -> int:
    ap = argparse.ArgumentParser(description="Generate M3 exec-oracle vectors (JVM capture, double-run digest check)")
    ap.add_argument("--out-dir", default=str(ROOT / "fixtures" / "kernel-vectors" / "exec-m3"))
    ap.add_argument("--lib-dir", default=str(ROOT / "tools" / "vmdbg" / "build" / "install" / "vmdbg" / "lib"))
    ap.add_argument("--classpath", action="append", default=[], help="extra classpath entries (jar or dir), repeatable")
    ap.add_argument("--build", action="store_true", help="run Gradle :tools:vmdbg:installDist :core-vm-testkit:jvmJar first")
    ap.add_argument("--timeout", type=int, default=600)
    ap.add_argument("--keep-second", action="store_true", help="keep the second (verification) tree for inspection")
    args = ap.parse_args()

    project = ROOT
    if args.build:
        rc = maybe_build(project)
        if rc != 0:
            find_java_c(f"gradle build failed with exit code {rc}")
            return rc

    lib_dir = Path(args.lib_dir).resolve()
    check_lib_dir(lib_dir)
    classpath_parts = list(args.classpath) + [str(lib_dir / "*")]
    classpath = os.pathsep.join(classpath_parts)
    java = find_java()

    out_dir = Path(args.out_dir).resolve()
    out_dir.parent.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)

    rc, out, err = run_capture(java, classpath, out_dir, args.timeout)
    if out:
        print(out.rstrip())
    if err:
        print(err.rstrip(), file=sys.stderr)
    if rc != 0:
        find_java_c(f"capture (run 1) failed with exit code {rc}")
        return rc

    second_dir = Path(tempfile.mkdtemp(prefix="exec-m3-verify-"))
    try:
        rc2, out2, err2 = run_capture(java, classpath, second_dir, args.timeout)
        if out2:
            print("run2: " + out2.rstrip().replace("\n", "\nrun2: "))
        if err2:
            print(err2.rstrip(), file=sys.stderr)
        if rc2 != 0:
            find_java_c(f"capture (run 2) failed with exit code {rc2}")
            return rc2

        tree1, files1 = tree_digest(out_dir)
        tree2, files2 = tree_digest(second_dir)
        print(f"exec-oracle: run1 tree sha256 = {tree1} ({len(files1)} files)")
        print(f"exec-oracle: run2 tree sha256 = {tree2} ({len(files2)} files)")
        if tree1 != tree2:
            only1 = sorted(set(files1) - set(files2))
            only2 = sorted(set(files2) - set(files1))
            diff = sorted(k for k in set(files1) & set(files2) if files1[k] != files2[k])
            find_java_c(f"determinism FAILED: only1={only1[:8]} only2={only2[:8]} differing={diff[:8]}")
            return 1
        print(f"exec-oracle: determinism OK (two runs identical); out={out_dir}")
        return 0
    finally:
        if args.keep_second:
            print(f"exec-oracle: kept second tree at {second_dir}")
        else:
            shutil.rmtree(second_dir, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
