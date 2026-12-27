#!/usr/bin/env python3
"""Run the JVM reference engine on an M0 fixture and write golden events/state.

This is a thin launcher around the vmdbg `kernel-oracle` subcommand
(`com.rusera.port.vmdbg.MainKt kernel-oracle`), whose implementation lives in
core-vm-testkit and is shipped in the vmdbg installDist lib directory by the
Gradle `implementation(project(":core-vm-testkit"))` dependency.  It needs a
built worktree:

    ./gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar

Classpath: only the jars under tools/vmdbg/build/install/vmdbg/lib/* (Gradle
installDist output).  No worktree class output directories are injected; the
testkit jar must be present in lib/ or the launcher fails fast with a rebuild
hint.

Usage:
  python tools/kernel-oracle/capture_m0.py \
      --fixture fixtures/kernel-m0/m0_flow.erb \
      --out fixtures/kernel-golden/m0 \
      [--entry MAIN] [--classpath EXTRA]

Exit code: 0 on success, 3 = BLOCKED (fixture / vmdbg lib / testkit jar
missing; printed as `BLOCKED: ...` on stderr), 2 on usage error, otherwise the
JVM exit code.  A missing artifact is never reported as success/skip.
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def find_java() -> str:
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        exe = Path(java_home) / "bin" / ("java.exe" if os.name == "nt" else "java")
        if exe.is_file():
            return str(exe)
    return "java"


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--fixture", required=True, type=Path, help=".erb fixture file (or directory with m0_flow.erb)")
    ap.add_argument("--out", required=True, type=Path, help="output directory for events.jsonl + state.json")
    ap.add_argument("--entry", default="MAIN")
    ap.add_argument("--lib-dir", type=Path, default=ROOT / "tools" / "vmdbg" / "build" / "install" / "vmdbg" / "lib")
    ap.add_argument("--classpath", default="", help="extra classpath entries prepended")
    ap.add_argument("--timeout", type=float, default=120.0)
    args = ap.parse_args()

    fixture = args.fixture.resolve()
    if not fixture.exists():
        print(f"capture_m0: fixture not found: {fixture}", file=sys.stderr)
        print(f"BLOCKED: fixture not found: {fixture}", file=sys.stderr)
        return 3
    lib_dir: Path = args.lib_dir.resolve()
    if not lib_dir.is_dir():
        print(
            f"capture_m0: missing {lib_dir}; build first with "
            "`:tools:vmdbg:installDist :core-vm-testkit:jvmJar`",
            file=sys.stderr,
        )
        print(f"BLOCKED: vmdbg lib dir missing: {lib_dir}", file=sys.stderr)
        return 3
    if not any(lib_dir.glob("core-vm-testkit*.jar")):
        print(
            f"capture_m0: {lib_dir} has no core-vm-testkit jar; rebuild with "
            "`:tools:vmdbg:installDist :core-vm-testkit:jvmJar`",
            file=sys.stderr,
        )
        print(f"BLOCKED: core-vm-testkit jar missing in {lib_dir}", file=sys.stderr)
        return 3

    entries: list[str] = []
    if args.classpath:
        entries.extend(p for p in args.classpath.split(os.pathsep) if p)
    entries.append(str(lib_dir / "*"))
    classpath = os.pathsep.join(entries)

    out_dir: Path = args.out.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = [
        find_java(),
        "-Xmx1g",
        "-cp",
        classpath,
        "com.rusera.port.vmdbg.MainKt",
        "kernel-oracle",
        "--fixture",
        str(fixture),
        "--out",
        str(out_dir),
        "--entry",
        args.entry.upper(),
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=args.timeout)
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    if proc.returncode != 0:
        print(f"capture_m0: JVM capture failed with exit {proc.returncode}", file=sys.stderr)
    return proc.returncode


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.TimeoutExpired as exc:
        print(f"capture_m0: timed out after {exc.timeout}s", file=sys.stderr)
        sys.exit(2)
