#!/usr/bin/env python3
"""Generate M1 variable/string oracle TSV from the Kotlin VariableStore reference.

The generator lives in core-vm-testkit
(`com.rusera.port.kernel.VarVectorsCapture`) and is shipped in the vmdbg
installDist lib directory:

    ./gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar

Usage:
  python tools/kernel-oracle/gen_var_vectors.py \
      [--out fixtures/kernel-vectors/vars/var_vectors.tsv] \
      [--map-out fixtures/kernel-vectors/vars/system_name_map.tsv] \
      [--lib-dir tools/vmdbg/build/install/vmdbg/lib] \
      [--classpath EXTRA] [--build] [--timeout 120]

Exit code: 0 on success, 2 on usage/setup error, otherwise the JVM exit code.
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
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument(
        "--out",
        type=Path,
        default=ROOT / "fixtures" / "kernel-vectors" / "vars" / "var_vectors.tsv",
    )
    ap.add_argument(
        "--map-out",
        type=Path,
        default=ROOT
        / "fixtures"
        / "kernel-vectors"
        / "vars"
        / "system_name_map.tsv",
    )
    ap.add_argument(
        "--lib-dir",
        type=Path,
        default=ROOT / "tools" / "vmdbg" / "build" / "install" / "vmdbg" / "lib",
    )
    ap.add_argument("--classpath", default="", help="extra classpath entries prepended")
    ap.add_argument(
        "--build",
        action="store_true",
        help="run gradlew installDist first (shared-gate jobs should prebuild externally)",
    )
    ap.add_argument("--timeout", type=float, default=120.0)
    args = ap.parse_args()

    if args.build:
        gradlew = ROOT / ("gradlew.bat" if os.name == "nt" else "gradlew")
        proc = subprocess.run(
            [
                str(gradlew),
                "--configure-on-demand",
                ":tools:vmdbg:installDist",
                ":core-vm-testkit:jvmJar",
            ],
            cwd=str(ROOT),
        )
        if proc.returncode != 0:
            print(
                f"gen_var_vectors: gradle build failed with exit {proc.returncode}",
                file=sys.stderr,
            )
            return 2

    lib_dir: Path = args.lib_dir.resolve()
    if not lib_dir.is_dir():
        print(
            f"gen_var_vectors: missing {lib_dir}; build first with "
            "`:tools:vmdbg:installDist :core-vm-testkit:jvmJar`",
            file=sys.stderr,
        )
        return 2
    if not any(lib_dir.glob("core-vm-testkit*.jar")):
        print(
            f"gen_var_vectors: {lib_dir} has no core-vm-testkit jar; rebuild with "
            "`:tools:vmdbg:installDist :core-vm-testkit:jvmJar`",
            file=sys.stderr,
        )
        return 2

    entries: list[str] = []
    if args.classpath:
        entries.extend(p for p in args.classpath.split(os.pathsep) if p)
    entries.append(str(lib_dir / "*"))
    classpath = os.pathsep.join(entries)

    out_path: Path = args.out.resolve()
    map_path: Path = args.map_out.resolve()
    out_path.parent.mkdir(parents=True, exist_ok=True)
    map_path.parent.mkdir(parents=True, exist_ok=True)

    cmd = [
        find_java(),
        "-Xmx1g",
        "-cp",
        classpath,
        "com.rusera.port.kernel.VarVectorsCapture",
        "--out",
        str(out_path),
        "--map-out",
        str(map_path),
    ]
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=args.timeout)
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    if proc.returncode != 0:
        print(
            f"gen_var_vectors: JVM generator failed with exit {proc.returncode}",
            file=sys.stderr,
        )
    return proc.returncode


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.TimeoutExpired as exc:
        print(f"gen_var_vectors: timed out after {exc.timeout}s", file=sys.stderr)
        sys.exit(2)
