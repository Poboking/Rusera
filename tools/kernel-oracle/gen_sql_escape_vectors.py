#!/usr/bin/env python3
"""Generate / check SQL_ESCAPE pure-value oracle vectors (WAVE2 w2-oracle).

Drives the live Kotlin `Builtins.registry["SQL_ESCAPE"]` handler through a
standalone generator (tools/kernel-oracle/sql-escape/GenSqlEscapeVectors.kt)
compiled against the already-built core-vm jars.  Emits the same TSV row
format as core-vm's BuiltinPureVectorsTest export into
tools/kernel-oracle/vectors/builtins/sql_escape_vectors.tsv (kept inside the
w2-oracle exclusive file surface; fixtures/kernel-vectors belongs to other lanes).

Usage:
  python gen_sql_escape_vectors.py            # (re)write committed tsv
  python gen_sql_escape_vectors.py --check    # regenerate to temp and diff

Exit codes: 0 ok/equal; 1 differs; 2 usage; 3 blocked (missing jars/kotlinc).
"""
from __future__ import annotations

import argparse
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
ANDROID = TOOLS.parent.parent
ROOT = ANDROID
ANDROID_ROOT = TOOLS.parent.parent
DEFAULT_OUT = TOOLS / "vectors" / "builtins" / "sql_escape_vectors.tsv"
GEN_SRC = TOOLS / "sql-escape" / "GenSqlEscapeVectors.kt"
GEN_BUILD = TOOLS / "sql-escape" / "build"

sys.path.insert(0, str(TOOLS))
import capture_real_turn as crt  # noqa: E402  (reuse jar discovery)


def core_jars() -> list[Path]:
    jars: list[Path] = []
    for mod in ("core-vm", "mod-api", "render-api", "core-platform"):
        libs = ANDROID / mod / "build" / "libs"
        found = sorted(libs.glob("*.jar")) if libs.is_dir() else []
        if not found:
            raise crt.Blocked(
                f"missing {mod} jar under {libs}; build core-vm JVM jar first: "
                "./gradlew --configure-on-demand :core-vm:jvmJar :mod-api:jvmJar :render-api:jvmJar :core-platform:jvmJar"
            )
        jars.append(found[0])
    return jars


def runtime_cp() -> list[Path]:
    jars = core_jars()
    stdlib = [j for j in crt.find_compiler_jars() if j.name.startswith(("kotlin-stdlib-", "kotlinx-coroutines-core-jvm-"))]
    return jars + stdlib


def compile_gen(java: Path) -> None:
    if not GEN_SRC.is_file():
        raise crt.Blocked(f"generator source missing: {GEN_SRC}")
    out_cls = GEN_BUILD / "oracle" / "capture" / "GenSqlEscapeVectorsKt.class"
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


def generate(out: Path) -> None:
    java = crt.find_java()
    compile_gen(java)
    cp = ";".join(str(p) for p in [GEN_BUILD] + runtime_cp())
    out.parent.mkdir(parents=True, exist_ok=True)
    rc = subprocess.run(
        [str(java), "-Dfile.encoding=UTF-8", "-cp", cp, "oracle.capture.GenSqlEscapeVectorsKt", str(out)],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if rc.returncode != 0:
        raise crt.Blocked(f"generator run failed rc={rc.returncode}: {(rc.stderr or rc.stdout)[-800:]}")
    for line in (rc.stdout or "").strip().splitlines()[-2:]:
        print(f"[sql-escape] {line}")


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[union-attr]
        except Exception:
            pass
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, default=DEFAULT_OUT)
    ap.add_argument("--check", action="store_true", help="regenerate to temp and compare with --out")
    a = ap.parse_args(argv)
    try:
        if not a.check:
            generate(a.out)
            print(f"[sql-escape] wrote {a.out}")
            return 0
        if not a.out.is_file():
            print(f"[sql-escape] BLOCKED: committed vectors missing: {a.out}", file=sys.stderr)
            return 3
        with tempfile.TemporaryDirectory(prefix="sql-escape-") as td:
            tmp = Path(td) / "sql_escape_vectors.tsv"
            generate(tmp)
            # Git for Windows (core.autocrlf=true) checks the committed LF TSV
            # out as CRLF while the generator writes LF on every platform.
            # Compare logical lines so checkout EOL conversion is not a false
            # mismatch; every other byte difference still fails.
            if tmp.read_bytes().replace(b"\r\n", b"\n") == a.out.read_bytes().replace(b"\r\n", b"\n"):
                rows = [ln for ln in a.out.read_text(encoding="utf-8").splitlines() if ln and not ln.startswith("#")]
                print(f"[sql-escape] PASS: {a.out} matches live generator ({len(rows)} vectors)")
                return 0
            print(f"[sql-escape] FAIL: {a.out} differs from live generator", file=sys.stderr)
            return 1
    except crt.Blocked as exc:
        print(f"[sql-escape] BLOCKED: {exc}", file=sys.stderr)
        return 3


if __name__ == "__main__":
    sys.exit(main())
