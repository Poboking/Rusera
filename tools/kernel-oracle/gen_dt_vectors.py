#!/usr/bin/env python3
"""Generate / check DataTable value-argument oracle vectors (WAVE2 w2-oracle).

Compiles tools/kernel-oracle/gen/GenDtVectors.kt against the already-built
core-vm jars, runs it to emit dt_*.tsv into
tools/kernel-oracle/vectors/builtins/, and (with --check) regenerates to a
temporary directory and diffs every file.

Usage:
  python gen_dt_vectors.py            # (re)write committed dt_*.tsv files
  python gen_dt_vectors.py --check    # regenerate to temp and diff

Exit codes: 0 ok/equal; 1 differs; 2 usage; 3 blocked (missing jars/kotlinc).
"""
from __future__ import annotations

import argparse
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
ANDROID_ROOT = TOOLS.parent.parent
ANDROID = ANDROID_ROOT
DEFAULT_OUTDIR = TOOLS / "vectors" / "builtins"
GEN_SRC = TOOLS / "gen" / "GenDtVectors.kt"
GEN_BUILD = TOOLS / "gen" / "build" / "dt"

sys.path.insert(0, str(TOOLS))
import capture_real_turn as crt  # noqa: E402


def core_jars() -> list[Path]:
    jars: list[Path] = []
    for mod in ("core-vm", "mod-api", "render-api", "core-platform"):
        libs = ANDROID / mod / "build" / "libs"
        found = sorted(libs.glob("*.jar")) if libs.is_dir() else []
        if not found:
            raise crt.Blocked(
                f"missing {mod} jar under {libs}; build core jars first: "
                "./gradlew --configure-on-demand :core-vm:jvmJar :mod-api:jvmJar "
                ":render-api:jvmJar :core-platform:jvmJar"
            )
        jars.append(found[0])
    return jars


def runtime_cp() -> list[Path]:
    jars = core_jars()
    stdlib = [
        j
        for j in crt.find_compiler_jars()
        if j.name.startswith(("kotlin-stdlib-", "kotlinx-coroutines-core-jvm-"))
    ]
    return jars + stdlib


def compile_gen(java: Path) -> None:
    if not GEN_SRC.is_file():
        raise crt.Blocked(f"generator source missing: {GEN_SRC}")
    out_cls = GEN_BUILD / "oracle" / "capture" / "GenDtVectorsKt.class"
    if out_cls.is_file() and out_cls.stat().st_mtime >= GEN_SRC.stat().st_mtime:
        return
    ccp = ";".join(str(p) for p in crt.find_compiler_jars())
    cp = ";".join(str(p) for p in runtime_cp())
    GEN_BUILD.mkdir(parents=True, exist_ok=True)
    rc = subprocess.run(
        [
            str(java), "-cp", ccp, "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler",
            "-no-stdlib", "-no-reflect", "-jvm-target", "17",
            "-classpath", cp, "-d", str(GEN_BUILD), str(GEN_SRC),
        ],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if rc.returncode != 0:
        raise crt.Blocked(f"generator compile failed rc={rc.returncode}: {(rc.stderr or rc.stdout)[-800:]}")


def generate(outdir: Path) -> None:
    java = crt.find_java()
    compile_gen(java)
    cp = ";".join(str(p) for p in [GEN_BUILD] + runtime_cp())
    outdir.mkdir(parents=True, exist_ok=True)
    rc = subprocess.run(
        [str(java), "-Dfile.encoding=UTF-8", "-cp", cp, "oracle.capture.GenDtVectorsKt", str(outdir)],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if rc.returncode != 0:
        raise crt.Blocked(f"generator run failed rc={rc.returncode}: {(rc.stderr or rc.stdout)[-800:]}")
    for line in (rc.stdout or "").strip().splitlines():
        print(f"[dt-vectors] {line}")


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[union-attr]
        except Exception:
            pass
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, default=DEFAULT_OUTDIR)
    ap.add_argument("--check", action="store_true", help="regenerate to temp and compare with --out")
    a = ap.parse_args(argv)
    try:
        if not a.check:
            generate(a.out)
            print(f"[dt-vectors] wrote dt_*.tsv under {a.out}")
            return 0
        committed = sorted(a.out.glob("dt_*.tsv"))
        if not committed:
            print(f"[dt-vectors] BLOCKED: committed vectors missing under {a.out}", file=sys.stderr)
            return 3
        with tempfile.TemporaryDirectory(prefix="dt-vectors-") as td:
            tmpdir = Path(td)
            generate(tmpdir)
            bad: list[str] = []
            generated = sorted(tmpdir.glob("dt_*.tsv"))
            if [p.name for p in generated] != [p.name for p in committed]:
                bad.append(
                    f"file set differs: committed={[p.name for p in committed]} "
                    f"generated={[p.name for p in generated]}"
                )
            total = 0
            for p in committed:
                q = tmpdir / p.name
                if not q.is_file():
                    bad.append(f"missing generated file {p.name}")
                    continue
                rows = [
                    ln for ln in p.read_text(encoding="utf-8").splitlines()
                    if ln and not ln.startswith("#")
                ]
                total += len(rows)
                if q.read_bytes() != p.read_bytes():
                    bad.append(f"{p.name} differs from live generator")
            if bad:
                for b in bad:
                    print(f"[dt-vectors] FAIL: {b}", file=sys.stderr)
                return 1
            print(f"[dt-vectors] PASS: {len(committed)} files / {total} vectors match live generator")
            return 0
    except crt.Blocked as exc:
        print(f"[dt-vectors] BLOCKED: {exc}", file=sys.stderr)
        return 3


if __name__ == "__main__":
    sys.exit(main())
