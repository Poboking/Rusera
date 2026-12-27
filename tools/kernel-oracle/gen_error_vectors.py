#!/usr/bin/env python3
"""Generate / check the error-family oracle vectors (fixtures/kernel-vectors/errors).

Compiles tools/kernel-oracle/gen/GenErrorVectors.kt against already-built core-vm
jars and runs it on the JVM ProcessRuntime. The emitted vectors are the Kotlin
oracle output (verbatim CodeEE message, funcName/line0/displayLine/pc, TRYC
caught console, uncaught abort state) — never hand-written expectations.

Usage:
  python gen_error_vectors.py                # (re)write committed vectors
  python gen_error_vectors.py --check        # regenerate to temp and diff
  python gen_error_vectors.py --lib-dir DIR  # explicit jars dir (else auto-probe)

The jars dir must contain core-vm-jvm-*.jar. Auto-probe order: --lib-dir,
$RUSERA_KERNEL_LIBS, <this worktree>/tools/vmdbg/build/install/vmdbg/lib,
<this worktree>/tools/erbcc/build/install/erbcc/lib, sibling worktree
wt-*/workspace-android/tools/{vmdbg,erbcc}/build/install/*/lib.

Exit codes: 0 ok/equal; 1 differs or generator mismatch; 2 usage;
3 blocked (missing jars / kotlinc / generator compile or run failure).
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
ANDROID = TOOLS.parent.parent
DEFAULT_OUTDIR = ANDROID / "fixtures" / "kernel-vectors" / "errors"
GEN_SRC = TOOLS / "gen" / "GenErrorVectors.kt"
GEN_BUILD = TOOLS / "gen" / "build" / "error"
GEN_CLASS = "oracle.capture.GenErrorVectorsKt"

sys.path.insert(0, str(TOOLS))
import capture_real_turn as crt  # noqa: E402


def _candidate_lib_dirs() -> list[Path]:
    cands: list[Path] = []
    env = os.environ.get("RUSERA_KERNEL_LIBS")
    if env:
        cands.append(Path(env))
    cands.append(ANDROID / "tools" / "vmdbg" / "build" / "install" / "vmdbg" / "lib")
    cands.append(ANDROID / "tools" / "erbcc" / "build" / "install" / "erbcc" / "lib")
    wt_root = ANDROID.parent
    for pat in ("wt-*/workspace-android/tools/vmdbg/build/install/vmdbg/lib",
                "wt-*/workspace-android/tools/erbcc/build/install/erbcc/lib"):
        cands.extend(sorted(wt_root.glob(pat)))
    return cands


def find_lib_dir(explicit: Path | None) -> Path:
    cands = [explicit] if explicit is not None else _candidate_lib_dirs()
    for d in cands:
        if d and d.is_dir() and any(d.glob("core-vm-jvm-*.jar")):
            return d
    raise crt.Blocked(
        "no core-vm-jvm-*.jar under --lib-dir/$RUSERA_KERNEL_LIBS/this worktree installDist or sibling "
        "wt-*/.../build/install/*/lib; build jars first or pass --lib-dir"
    )


def compile_gen(java: Path, lib_dir: Path) -> None:
    if not GEN_SRC.is_file():
        raise crt.Blocked(f"generator source missing: {GEN_SRC}")
    compiler_jars = crt.find_compiler_jars()
    runtime_jars = sorted(lib_dir.glob("*.jar"))
    cp_sep = ";" if os.name == "nt" else ":"
    ccp = cp_sep.join(str(p) for p in compiler_jars)
    cp = cp_sep.join(str(p) for p in runtime_jars)
    GEN_BUILD.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [
            str(java), "-cp", ccp, "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler",
            "-no-stdlib", "-no-reflect", "-jvm-target", "17",
            "-classpath", cp, "-d", str(GEN_BUILD), str(GEN_SRC),
        ],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if proc.returncode != 0:
        raise crt.Blocked(
            f"generator compile failed rc={proc.returncode}: {(proc.stderr or proc.stdout)[-1200:]}"
        )


def generate(outdir: Path, lib_dir: Path) -> list[str]:
    java = crt.find_java()
    compile_gen(java, lib_dir)
    cp_sep = ";" if os.name == "nt" else ":"
    cp = cp_sep.join([str(GEN_BUILD)] + [str(p) for p in sorted(lib_dir.glob("*.jar"))])
    outdir.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [str(java), "-Xmx1g", "-Dfile.encoding=UTF-8", "-cp", cp, GEN_CLASS, str(outdir)],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if proc.returncode != 0:
        raise crt.Blocked(f"generator run failed rc={proc.returncode}: {(proc.stderr or proc.stdout)[-1200:]}")
    lines = [ln for ln in (proc.stdout or "").splitlines() if ln.strip()]
    return lines


def tree_files(root: Path) -> dict[str, bytes]:
    out: dict[str, bytes] = {}
    if not root.is_dir():
        return out
    for p in sorted(root.rglob("*")):
        if p.is_file():
            out[p.relative_to(root).as_posix()] = p.read_bytes()
    return out


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[union-attr]
        except Exception:
            pass
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", type=Path, default=DEFAULT_OUTDIR)
    ap.add_argument("--lib-dir", type=Path, default=None)
    ap.add_argument("--check", action="store_true", help="regenerate to temp and compare with --out")
    ap.add_argument("--verbose", action="store_true")
    a = ap.parse_args(argv)
    try:
        lib_dir = find_lib_dir(a.lib_dir)
        print(f"[error-vectors] lib-dir={lib_dir}")
        with tempfile.TemporaryDirectory(prefix="error-vectors-") as td:
            tmpdir = Path(td)
            lines = generate(tmpdir, lib_dir)
            if a.verbose:
                for ln in lines:
                    print(f"[error-vectors] {ln}")
            generated = tree_files(tmpdir)
            if not a.check:
                # two runs must be byte-identical (generator determinism)
                with tempfile.TemporaryDirectory(prefix="error-vectors2-") as td2:
                    generate(Path(td2), lib_dir)
                    again = tree_files(Path(td2))
                if again != generated:
                    print("[error-vectors] FAIL: two generator runs differ", file=sys.stderr)
                    return 1
                for rel, data in generated.items():
                    dst = a.out / rel
                    dst.parent.mkdir(parents=True, exist_ok=True)
                    dst.write_bytes(data)
                cases = sum(1 for k in generated if k.startswith("cases/") and k.endswith(".json"))
                print(f"[error-vectors] wrote {cases} error vectors under {a.out}")
                return 0
            committed = tree_files(a.out)
            if not committed:
                print(f"[error-vectors] BLOCKED: committed vectors missing under {a.out}", file=sys.stderr)
                return 3
            bad: list[str] = []
            if sorted(committed) != sorted(generated):
                extra = sorted(set(generated) - set(committed))
                missing = sorted(set(committed) - set(generated))
                bad.append(f"file set differs: new={extra} gone={missing}")
            for rel in sorted(set(committed) & set(generated)):
                if committed[rel] != generated[rel]:
                    bad.append(f"{rel} differs from live generator")
            if bad:
                for b in bad:
                    print(f"[error-vectors] FAIL: {b}", file=sys.stderr)
                return 1
            cases = sum(1 for k in committed if k.startswith("cases/") and k.endswith(".json"))
            print(f"[error-vectors] PASS: {len(committed)} files / {cases} vectors match live generator")
            return 0
    except crt.Blocked as exc:
        print(f"[error-vectors] BLOCKED: {exc}", file=sys.stderr)
        return 3


if __name__ == "__main__":
    sys.exit(main())
