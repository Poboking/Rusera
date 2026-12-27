#!/usr/bin/env python3
"""Generate M1 save oracle vectors from the Kotlin SaveFormat/SaveTextFormat/SaveCodec.

The generator lives in core-vm-testkit
(`com.rusera.port.kernel.SaveVectorsCapture`) and ships in the vmdbg installDist
lib directory together with core-vm:

    ./gradlew --configure-on-demand :tools:vmdbg:installDist :core-vm-testkit:jvmJar

Usage:
  python tools/kernel-oracle/gen_save_vectors.py \\
      [--out-dir fixtures/kernel-vectors/save] \\
      [--save03 fixtures/saves/save03.sav] \\
      [--lib-dir tools/vmdbg/build/install/vmdbg/lib] \\
      [--classpath EXTRA] [--build] [--timeout 240]

Outputs (all under --out-dir):
  manifest.tsv         vector table (see header comment for the column contract)
  save03.decode.tsv    decoded truth table for the real save03.sav
  blobs/*.bin          input/encoded bytes referenced by manifest rows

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
        "--out-dir",
        type=Path,
        default=ROOT / "fixtures" / "kernel-vectors" / "save",
    )
    ap.add_argument(
        "--save03",
        type=Path,
        default=ROOT / "fixtures" / "saves" / "save03.sav",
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
    ap.add_argument("--timeout", type=float, default=240.0)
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
                f"gen_save_vectors: gradle build failed with exit {proc.returncode}",
                file=sys.stderr,
            )
            return 2

    lib_dir: Path = args.lib_dir.resolve()
    if not lib_dir.is_dir():
        print(
            f"gen_save_vectors: missing {lib_dir}; build first with "
            "`:tools:vmdbg:installDist :core-vm-testkit:jvmJar`",
            file=sys.stderr,
        )
        return 2
    if not any(lib_dir.glob("core-vm-testkit*.jar")):
        print(
            f"gen_save_vectors: {lib_dir} has no core-vm-testkit jar; rebuild with "
            "`:tools:vmdbg:installDist :core-vm-testkit:jvmJar`",
            file=sys.stderr,
        )
        return 2

    save03: Path = args.save03.resolve()
    if not save03.is_file():
        print(f"gen_save_vectors: missing real save {save03}", file=sys.stderr)
        return 2

    entries: list[str] = []
    if args.classpath:
        entries.extend(p for p in args.classpath.split(os.pathsep) if p)
    entries.append(str(lib_dir / "*"))
    classpath = os.pathsep.join(entries)

    out_dir: Path = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    cmd = [
        find_java(),
        "-Xmx1g",
        "-Dfile.encoding=UTF-8",
        "-Dsun.stdout.encoding=UTF-8",
        "-Dsun.stderr.encoding=UTF-8",
        "-cp",
        classpath,
        "com.rusera.port.kernel.SaveVectorsCapture",
        "--out-dir",
        str(out_dir),
        "--save03",
        str(save03),
    ]
    proc = subprocess.run(cmd, capture_output=True, timeout=args.timeout)
    stdout = proc.stdout.decode("utf-8", errors="replace")
    stderr = proc.stderr.decode("utf-8", errors="replace")
    if stdout:
        sys.stdout.write(stdout)
    if stderr:
        sys.stderr.write(stderr)
    if proc.returncode != 0:
        print(
            f"gen_save_vectors: JVM generator failed with exit {proc.returncode}",
            file=sys.stderr,
        )
    return proc.returncode


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.TimeoutExpired as exc:
        print(f"gen_save_vectors: timed out after {exc.timeout}s", file=sys.stderr)
        sys.exit(2)
