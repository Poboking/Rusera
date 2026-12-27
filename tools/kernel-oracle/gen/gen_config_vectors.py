#!/usr/bin/env python3
"""Export the Kotlin live config registry (I4: export-only, never hand-copied).

Runs ConfigSpecProbe.java against a compiled core-vm JVM jar plus kotlin-stdlib and
writes deterministic TSV tables next to this script under `config/`:

  config_keys.tsv      ordinal <TAB> code <TAB> name
  config_specs.tsv     index <TAB> key_code <TAB> key_name <TAB> group <TAB> value_type
                       <TAB> jp_label <TAB> en_label <TAB> default_value
                       <TAB> redirect_code <TAB> gui_lo <TAB> gui_hi
  config_enums.tsv     kind <TAB> index <TAB> constant
  config_meta.tsv      key <TAB> value   (counts, value-type flags/enum kinds)
  config_hot_keys.tsv  ordinal <TAB> code <TAB> name

`default_value` is "TYPE:payload" (BOOL:true, INT:760, LONG:0, STRING:<escaped>,
CHAR:<utf16 unit>, COLOR:r,g,b, STRING_LIST:<escaped items joined by U+001F>,
LONG_LIST:<items joined by U+001F>, ENUM:<kind>:<escaped constant>).
Cell strings escape backslash, tab, LF and CR.

The Rust crate `rusera-vm-config` embeds these TSVs with include_str! and asserts
every table row against its own enums/loader, so a Kotlin registry change without a
regeneration fails the crate tests.

Usage:
  python tools/kernel-oracle/gen/gen_config_vectors.py
  python tools/kernel-oracle/gen/gen_config_vectors.py --core-vm-jar <jar> --kotlin-stdlib <jar>
  python tools/kernel-oracle/gen/gen_config_vectors.py --build   # run Gradle :core-vm:jvmJar first

Toolchain discovery: JAVA_HOME/bin/java(javac) or PATH; core-vm jar from
--core-vm-jar, else <workspace-android>/core-vm/build/libs/core-vm-jvm-*.jar, else the
shared main checkout under D:/work/workspace when present (the config source
directory is identical between that checkout and this lane's baseline; pass
--core-vm-jar to pin another build). kotlin-stdlib from --kotlin-stdlib, else the
Gradle module cache (~/.gradle or GRADLE_USER_HOME), highest version first.

The probe is run twice (target dir + fresh temp dir) and the trees must be
byte-identical; otherwise the generator exits non-zero and writes nothing.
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

GEN_DIR = Path(__file__).resolve().parent
ROOT = GEN_DIR.parents[2]  # <wt>/workspace-android
PROBE = GEN_DIR / "ConfigSpecProbe.java"
DEFAULT_OUT = GEN_DIR / "config"
EXPECTED_FILES = (
    "config_keys.tsv",
    "config_specs.tsv",
    "config_enums.tsv",
    "config_meta.tsv",
    "config_hot_keys.tsv",
)

# Shared main checkout fallback for a prebuilt core-vm jar (config sources identical
# to this lane's baseline; see report). Kept as an explicit fallback, never silent.
SHARED_MAIN_JARS = (
    Path("D:/work/workspace/workspace-android/core-vm/build/libs"),
)


def find_java_tool(name: str) -> str:
    exe = name + (".exe" if os.name == "nt" else "")
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        cand = Path(java_home) / "bin" / exe
        if cand.is_file():
            return str(cand)
    found = shutil.which(name)
    if found:
        return found
    raise SystemExit(f"gen_config_vectors: {name} not found (set JAVA_HOME or PATH)")


def find_core_vm_jar(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            raise SystemExit(f"gen_config_vectors: core-vm jar missing: {p}")
        return p
    local = ROOT / "core-vm" / "build" / "libs"
    candidates = sorted(local.glob("core-vm-jvm-*.jar"))
    for d in SHARED_MAIN_JARS:
        candidates.extend(sorted(d.glob("core-vm-jvm-*.jar")))
    for c in candidates:
        if c.is_file():
            return c
    raise SystemExit(
        "gen_config_vectors: no core-vm-jvm-*.jar found; build it with "
        "`./gradlew --configure-on-demand :core-vm:jvmJar` or pass --core-vm-jar"
    )


def find_kotlin_stdlib(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            raise SystemExit(f"gen_config_vectors: kotlin-stdlib missing: {p}")
        return p
    roots = []
    if os.environ.get("GRADLE_USER_HOME"):
        roots.append(Path(os.environ["GRADLE_USER_HOME"]))
    roots.append(Path.home() / ".gradle")
    candidates: list[Path] = []
    for root in roots:
        base = root / "caches" / "modules-2" / "files-2.1" / "org.jetbrains.kotlin" / "kotlin-stdlib"
        candidates.extend(base.glob("*/*/kotlin-stdlib-*.jar"))
    if not candidates:
        raise SystemExit(
            "gen_config_vectors: kotlin-stdlib-*.jar not found in Gradle cache; "
            "pass --kotlin-stdlib"
        )
    # Highest version directory name last; stable tie-break by path.
    candidates.sort(key=lambda p: (p.parents[1].name, str(p)))
    return candidates[-1]


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    cp = subprocess.run(cmd, text=True, capture_output=True, **kw)
    if cp.returncode != 0:
        sys.stderr.write(cp.stdout)
        sys.stderr.write(cp.stderr)
        raise SystemExit(f"gen_config_vectors: command failed ({cp.returncode}): {' '.join(cmd)}")
    return cp


def generate(out_dir: Path, jar: Path, stdlib: Path, javac: str, java: str) -> None:
    sep = os.pathsep
    with tempfile.TemporaryDirectory(prefix="config-probe-") as tmp:
        tmp_path = Path(tmp)
        classes = tmp_path / "classes"
        classes.mkdir()
        cp_compile = f"{jar}{sep}{stdlib}"
        run([
            javac, "-encoding", "UTF-8", "-cp", cp_compile, "-d", str(classes), str(PROBE),
        ])
        cp_run = f"{classes}{sep}{jar}{sep}{stdlib}"
        run([java, "-Dfile.encoding=UTF-8", "-cp", cp_run, "ConfigSpecProbe", str(out_dir)])


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--core-vm-jar", default=None)
    ap.add_argument("--kotlin-stdlib", default=None)
    ap.add_argument("--out-dir", default=str(DEFAULT_OUT))
    ap.add_argument("--build", action="store_true", help="run Gradle :core-vm:jvmJar first")
    args = ap.parse_args()

    if args.build:
        gradlew = ROOT / ("gradlew.bat" if os.name == "nt" else "gradlew")
        run([str(gradlew), "--configure-on-demand", ":core-vm:jvmJar"], cwd=str(ROOT))

    java = find_java_tool("java")
    javac = find_java_tool("javac")
    jar = find_core_vm_jar(args.core_vm_jar)
    stdlib = find_kotlin_stdlib(args.kotlin_stdlib)
    out_dir = Path(args.out_dir).resolve()

    with tempfile.TemporaryDirectory(prefix="config-gen-a-") as first, \
            tempfile.TemporaryDirectory(prefix="config-gen-b-") as second:
        a, b = Path(first), Path(second)
        generate(a, jar, stdlib, javac, java)
        generate(b, jar, stdlib, javac, java)
        for name in EXPECTED_FILES:
            fa, fb = a / name, b / name
            if not fa.is_file() or not fb.is_file():
                raise SystemExit(f"gen_config_vectors: probe did not emit {name}")
            if fa.read_bytes() != fb.read_bytes():
                raise SystemExit(f"gen_config_vectors: nondeterministic output in {name}")
        out_dir.mkdir(parents=True, exist_ok=True)
        for name in EXPECTED_FILES:
            shutil.copyfile(a / name, out_dir / name)

    digest = hashlib.sha256()
    for name in EXPECTED_FILES:
        digest.update((out_dir / name).read_bytes())
    print(f"gen_config_vectors: wrote {len(EXPECTED_FILES)} tables to {out_dir}")
    print(f"gen_config_vectors: core-vm jar sha256={hashlib.sha256(jar.read_bytes()).hexdigest()}")
    print(f"gen_config_vectors: tree sha256={digest.hexdigest()}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
