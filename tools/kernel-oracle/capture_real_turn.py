#!/usr/bin/env python3
"""Reproduce and verify the desktop real-turn golden (WAVE2 lane w2-oracle).

Drives the Kotlin desktop VM headless through the real program.erbc turn
`BEGIN TITLE -> new game -> first screen`, captures UTF-16LE hex console/state
artifacts (see desktop-capture/RealTurnCapture.kt) and compares them with the
committed golden in fixtures/kernel-golden/real-turn/<case>/.

Usage:
  python capture_real_turn.py --case title-newgame-firstscreen --verify
  python capture_real_turn.py --case title-newgame-firstscreen --update-golden
  python capture_real_turn.py --case title-newgame-rest-to-8am --verify

Per-case scripts and stop tokens live in CASE_DEFAULTS; --script/--stop-on
override them for one-off probes.

Exit codes: 0 PASS / golden updated; 1 FAIL (differs); 2 usage; 3 BLOCKED
(missing desktop installDist / JDK 17 / kotlinc jars / erbc / corpus).

Determinism notes: events.jsonl + state.json are byte-identical across runs
except for the startup dictionary-load timing line `字典加载完毕 用时<N>毫秒`
in screen 0 line 0 (`VOLATILE_PATTERNS`).  Comparison decodes UTF-16LE hex
records and masks only those spans; every other byte must match.  capture.json
is metadata (timestamps / elapsed / hostname / paths) and is compared field by
field ignoring environment + timing fields.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
ANDROID = TOOLS.parent.parent  # <worktree>/workspace-android
WORKTREE = ANDROID.parent
FIXTURES = ANDROID / "fixtures"
GOLDEN_BASE = FIXTURES / "kernel-golden" / "real-turn"

DRIVER_SRC = TOOLS / "desktop-capture" / "RealTurnCapture.kt"
DRIVER_CLASSES = TOOLS / "desktop-capture" / "build"
DESKTOP_LIB = ANDROID / "desktop" / "build" / "install" / "desktop" / "lib"

DEFAULT_ERBC_DIR = Path(r"D:\work\workspace-android\workspace-android\tools\erbcc\build\erbc-out\erbc.v1")
# Canonical plan corpus root has an empty CSV/ directory in this checkout; the
# fixcore copy has the full 236-file CSV tree (VariableSize.csv sha 2507b2b2...)
# and the same 5085 ERB files.  Override with --corpus-root.
DEFAULT_CORPUS_ROOT = Path(r"D:\work\workspace-android\eraTW4.981-261116-EAGLOV3")

# Real-time dependent output: startup dictionary-load elapsed milliseconds.
VOLATILE_PATTERNS = [re.compile(r"用时[0-9]+毫秒")]

# case -> (script file under desktop-capture/scripts, stop_on text)
CASE_DEFAULTS = {
    "title-newgame-firstscreen": ("title-newgame-firstscreen.txt", "第1日"),
    "title-newgame-rest-to-8am": ("title-newgame-rest-to-8am.txt", "春之月 1日(一)元旦8时00分"),
}


class Blocked(Exception):
    pass


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def find_java() -> Path:
    cands = []
    if os.environ.get("JAVA_HOME"):
        cands.append(Path(os.environ["JAVA_HOME"]) / "bin" / "java.exe")
    cands += [Path(r"D:\work\jdk17\bin\java.exe"), Path(r"C:\Program Files\Java\jdk-17\bin\java.exe")]
    which = shutil.which("java")
    if which:
        cands.append(Path(which))
    for c in cands:
        if c.is_file():
            return c
    raise Blocked("no java found (need JDK 17; set JAVA_HOME)")


def find_compiler_jars() -> list[Path]:
    homes = []
    for env in ("GRADLE_USER_HOME",):
        if os.environ.get(env):
            homes.append(Path(os.environ[env]))
    homes += [Path.home() / ".gradle", Path(r"D:\work\gradle-home")]
    cache = None
    for h in homes:
        m = h / "caches" / "modules-2" / "files-2.1"
        if m.is_dir():
            cache = m
            break
    if cache is None:
        raise Blocked("gradle module cache not found (set GRADLE_USER_HOME)")

    def pick(group: str, artifact: str, version: str) -> Path | None:
        d = cache / group / artifact / version
        if not d.is_dir():
            return None
        exact = f"{artifact}-{version}.jar"
        found = [p for p in sorted(d.rglob("*.jar")) if p.name == exact]
        if found:
            return found[0]
        for p in sorted(d.rglob("*.jar")):
            if p.name.startswith(f"{artifact}-{version}") and not p.name.endswith(("-sources.jar", "-all.jar")):
                return p
        return None

    def pick_any(group: str, artifact: str, prefer: str) -> Path | None:
        base = cache / group / artifact
        if not base.is_dir():
            return None
        vers = sorted([p.name for p in base.iterdir() if p.is_dir()], reverse=True)
        if prefer in vers:
            vers.remove(prefer)
            vers.insert(0, prefer)
        for v in vers:
            p = pick(group, artifact, v)
            if p:
                return p
        return None

    kver = "2.4.21"
    jars = [
        pick("org.jetbrains.kotlin", "kotlin-compiler-embeddable", kver),
        pick("org.jetbrains.kotlin", "kotlin-stdlib", kver),
        pick("org.jetbrains.kotlin", "kotlin-script-runtime", kver),
        pick("org.jetbrains.intellij.deps", "trove4j", "1.0.20200330"),
        pick("org.jetbrains.kotlin", "kotlin-daemon-embeddable", kver),
        pick_any("org.jetbrains.kotlinx", "kotlinx-coroutines-core-jvm", "1.8.0"),
    ]
    ann = DESKTOP_LIB / "annotations-13.0.jar"
    jars.append(ann if ann.is_file() else pick("org.jetbrains", "annotations", "13.0"))
    missing = [str(j) for j in jars if j is None or not j.is_file()]
    if missing:
        raise Blocked(f"kotlinc jars missing from gradle cache: {missing}")
    return jars  # type: ignore[return-value]


def desktop_jars() -> list[Path]:
    if not DESKTOP_LIB.is_dir():
        raise Blocked(
            f"desktop installDist missing: {DESKTOP_LIB} "
            "(run: ./gradlew --configure-on-demand :desktop:installDist)"
        )
    jars = sorted(DESKTOP_LIB.glob("*.jar"))
    if not jars:
        raise Blocked(f"no jars under {DESKTOP_LIB}")
    return jars


def compile_driver(java: Path) -> None:
    if not DRIVER_SRC.is_file():
        raise Blocked(f"driver source missing: {DRIVER_SRC}")
    out_cls = DRIVER_CLASSES / "oracle" / "capture" / "RealTurnCaptureKt.class"
    if out_cls.is_file() and out_cls.stat().st_mtime >= DRIVER_SRC.stat().st_mtime:
        return
    jars = desktop_jars()
    ccp = ";".join(str(p) for p in find_compiler_jars())
    cls_path = ";".join(str(p) for p in jars)
    DRIVER_CLASSES.mkdir(parents=True, exist_ok=True)
    rc = subprocess.run(
        [
            str(java), "-cp", ccp, "org.jetbrains.kotlin.cli.jvm.K2JVMCompiler",
            "-no-stdlib", "-no-reflect", "-jvm-target", "17",
            "-classpath", cls_path, "-d", str(DRIVER_CLASSES), str(DRIVER_SRC),
        ],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if rc.returncode != 0:
        raise Blocked(f"driver compile failed rc={rc.returncode}: {(rc.stderr or rc.stdout)[-600:]}")


def make_isolated_root(corpus_root: Path, target: Path) -> None:
    if target.is_dir() and (target / "CSV").exists() and (target / "ERB").exists():
        return
    script = TOOLS / "make_isolated_game_root.py"
    rc = subprocess.run(
        [sys.executable, "-X", "utf8", str(script), "--source", str(corpus_root), "--target", str(target), "--force"],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    if rc.returncode != 0:
        raise Blocked(f"isolated game root failed: {(rc.stdout + rc.stderr)[-400:]}")


def run_capture(args: argparse.Namespace, out_dir: Path, work_dir: Path) -> int:
    erbc = Path(args.erbc_dir)
    for n in ("program.erbc", "program.meta", "program.stmt.idx"):
        if not (erbc / n).is_file():
            raise Blocked(f"missing erbc artifact: {erbc / n}")
    corpus = Path(args.corpus_root)
    if not (corpus / "CSV" / "VariableSize.csv").is_file():
        raise Blocked(
            f"corpus root lacks CSV/VariableSize.csv: {corpus} "
            "(canonical plan root has an empty CSV/; pass --corpus-root to a full copy)"
        )
    java = find_java()
    jars = desktop_jars()
    compile_driver(java)
    if out_dir.exists():
        shutil.rmtree(out_dir)
    work_dir.mkdir(parents=True, exist_ok=True)
    out_dir.mkdir(parents=True, exist_ok=True)
    game_root = work_dir / "game-root"
    make_isolated_root(corpus, game_root)
    cp = ";".join([str(p) for p in jars] + [str(DRIVER_CLASSES)])
    script = Path(args.script)
    if not script.is_file():
        raise Blocked(f"input script missing: {script}")
    cmd = [
        str(java), "-Dfile.encoding=UTF-8", "-cp", cp, "oracle.capture.RealTurnCaptureKt",
        "--erbc-dir", str(erbc), "--game-dir", str(game_root),
        "--work", str(work_dir / "work"), "--out", str(out_dir),
        "--case", args.case, "--script", str(script),
        "--stop-on", args.stop_on, "--source-game-dir", str(corpus),
        "--max-screens", str(args.max_screens),
    ]
    log = work_dir / "run.log"
    with log.open("w", encoding="utf-8") as lf:
        rc = subprocess.run(cmd, stdout=lf, stderr=subprocess.STDOUT)
    cap = json.loads((out_dir / "capture.json").read_text(encoding="utf-8"))
    tail = log.read_text(encoding="utf-8", errors="replace").splitlines()[-1] if log.is_file() else ""
    print(f"[capture_real_turn] rc={rc.returncode} status={cap.get('status')} screens={cap.get('screens')} "
          f"inputs={cap.get('inputs_scripted_consumed')}/{cap.get('inputs_scripted_total')} log={tail[:240]}")
    return rc.returncode if rc.returncode != 0 else (0 if cap.get("status") in ("STOPPED_ON", "COMPLETED") else 1)


def decode_hex(h: str) -> str:
    return bytes.fromhex(h).decode("utf-16-le", errors="replace")


def mask(text: str) -> str:
    for pat in VOLATILE_PATTERNS:
        text = pat.sub("<VOLATILE>", text)
    return text


def load_events(p: Path) -> list[tuple[str, str]]:
    """Return [(kind, decoded-or-masked text)] from events.jsonl."""
    rows: list[tuple[str, str]] = []
    for ln in p.read_text(encoding="utf-8").splitlines():
        if not ln.strip():
            continue
        e = json.loads(ln)
        kind = e.get("kind")
        if kind == "print":
            rows.append(("print", mask(decode_hex(e["utf16le_hex"]))))
        else:
            rows.append((kind, ""))
    return rows


def compare_events(golden_p: Path, actual_p: Path) -> tuple[bool, str]:
    ga = golden_p.read_text(encoding="utf-8").splitlines()
    gb = actual_p.read_text(encoding="utf-8").splitlines()
    if len(ga) != len(gb):
        return False, f"line count golden={len(ga)} actual={len(gb)}"
    first: tuple[int, str, str] | None = None
    for i, (a, b) in enumerate(zip(ga, gb)):
        ea = json.loads(a); eb = json.loads(b)
        if ea.get("kind") == "print" and eb.get("kind") == "print":
            da, db = decode_hex(ea["utf16le_hex"]), decode_hex(eb["utf16le_hex"])
            if mask(da) == mask(db) and da == db:
                continue
            if mask(da) == mask(db):
                continue
            if first is None:
                first = (i, mask(da), mask(db))
        elif a != b:
            if first is None:
                first = (i, a[:160], b[:160])
    if first:
        return False, f"events.jsonl first diff line {first[0]}: golden={first[1]!r} actual={first[2]!r}"
    return True, f"events.jsonl lines={len(ga)} equal (volatile masked: {[p.pattern for p in VOLATILE_PATTERNS]})"


def compare_state(golden_p: Path, actual_p: Path) -> tuple[bool, str]:
    a = golden_p.read_bytes(); b = actual_p.read_bytes()
    if a == b:
        return True, f"state.json byte-identical sha256={hashlib.sha256(a).hexdigest()[:16]}"
    return False, f"state.json differs golden_sha={hashlib.sha256(a).hexdigest()[:16]} actual_sha={hashlib.sha256(b).hexdigest()[:16]}"


def compare_console(golden_dir: Path, actual_dir: Path) -> tuple[bool, str]:
    gd = golden_dir / "console"; ad = actual_dir / "console"
    if not gd.is_dir() or not ad.is_dir():
        return False, "console/ directory missing"
    names = sorted(p.name for p in gd.glob("*.hex"))
    anames = sorted(p.name for p in ad.glob("*.hex"))
    if names != anames:
        return False, f"console file sets differ golden={len(names)} actual={len(anames)}"
    diffs = []
    for n in names:
        g_lines = (gd / n).read_text(encoding="utf-8").splitlines()
        a_lines = (ad / n).read_text(encoding="utf-8").splitlines()
        if g_lines[:1] != a_lines[:1] or len(g_lines) != len(a_lines):
            diffs.append(n); continue
        for gl, al in zip(g_lines[1:], a_lines[1:]):
            gx = gl.split("\t", 1); ax = al.split("\t", 1)
            if gx[0] != ax[0] or mask(decode_hex(gx[1])) != mask(decode_hex(ax[1])):
                diffs.append(n); break
    if diffs:
        return False, f"console differs in {len(diffs)} file(s): {diffs[:6]}"
    return True, f"console {len(names)} file(s) equal (volatile masked)"


CAPTURE_IGNORED = {"environment", "started_at_utc", "elapsed_ms", "corpus", "erbc", "script"}


def compare_capture(golden_p: Path, actual_p: Path) -> tuple[bool, str]:
    g = json.loads(golden_p.read_text(encoding="utf-8"))
    a = json.loads(actual_p.read_text(encoding="utf-8"))
    problems = []
    for k, v in g.items():
        if k in CAPTURE_IGNORED:
            continue
        if a.get(k) != v:
            problems.append(f"{k}: golden={v!r} actual={a.get(k)!r}")
    # Smooth fields: script sha; erbc artifact shas; corpus structural counts.
    if g.get("script", {}).get("sha256") != a.get("script", {}).get("sha256"):
        problems.append("script.sha256 differs")
    ge = {x["name"]: x["sha256"] for x in g.get("erbc", {}).get("artifacts", [])}
    ae = {x["name"]: x["sha256"] for x in a.get("erbc", {}).get("artifacts", [])}
    if ge != ae:
        problems.append(f"erbc artifacts differ: golden={ge} actual={ae}")
    for k in ("erb_files", "csv_files", "variable_size_csv_sha256"):
        if g.get("corpus", {}).get(k) != a.get("corpus", {}).get(k):
            problems.append(f"corpus.{k} differs")
    if g.get("metadata", {}).get("functions") != a.get("metadata", {}).get("functions"):
        problems.append("metadata.functions differs")
    if problems:
        return False, "; ".join(problems)
    return True, "capture.json structural fields equal"


def compare_golden(golden: Path, actual: Path) -> bool:
    ok_all = True
    for label, fn in (
        ("events", lambda: compare_events(golden / "events.jsonl", actual / "events.jsonl")),
        ("state", lambda: compare_state(golden / "state.json", actual / "state.json")),
        ("console", lambda: compare_console(golden, actual)),
        ("capture", lambda: compare_capture(golden / "capture.json", actual / "capture.json")),
    ):
        ok, msg = fn()
        print(f"  [{label}] {'PASS' if ok else 'FAIL'} - {msg}")
        ok_all = ok_all and ok
    return ok_all


def update_golden(golden: Path, actual: Path) -> None:
    if golden.exists():
        shutil.rmtree(golden)
    golden.mkdir(parents=True, exist_ok=True)
    for n in ("events.jsonl", "state.json", "capture.json"):
        shutil.copy2(actual / n, golden / n)
    shutil.copytree(actual / "console", golden / "console")


def main(argv: list[str] | None = None) -> int:
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")  # type: ignore[union-attr]
        except Exception:
            pass
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--case", required=True)
    ap.add_argument("--golden", type=Path, default=None)
    ap.add_argument("--erbc-dir", default=str(DEFAULT_ERBC_DIR))
    ap.add_argument("--corpus-root", default=str(DEFAULT_CORPUS_ROOT))
    ap.add_argument("--script", default=None, help="input script (default: per-case from CASE_DEFAULTS)")
    ap.add_argument("--stop-on", default=None, help="stop token (default: per-case from CASE_DEFAULTS)")
    ap.add_argument("--max-screens", type=int, default=600)
    ap.add_argument("--work-root", type=Path, default=TOOLS / "build" / "real-turn")
    ap.add_argument("--update-golden", action="store_true")
    ap.add_argument("--verify", action="store_true")
    ap.add_argument("--keep-actual", type=Path, default=None, help="copy actual capture here after run")
    a = ap.parse_args(argv)
    default_script, default_stop = CASE_DEFAULTS.get(
        a.case, CASE_DEFAULTS["title-newgame-firstscreen"]
    )
    if a.script is None:
        a.script = str(TOOLS / "desktop-capture" / "scripts" / default_script)
    if a.stop_on is None:
        a.stop_on = default_stop
    golden = a.golden or (GOLDEN_BASE / a.case)
    work = a.work_root / a.case
    out = work / "actual"
    try:
        rc = run_capture(a, out, work)
        if rc != 0:
            print(f"[capture_real_turn] BLOCKED/FAIL: capture rc={rc}", file=sys.stderr)
            return 1
        if a.keep_actual:
            if a.keep_actual.exists():
                shutil.rmtree(a.keep_actual)
            shutil.copytree(out, a.keep_actual)
        if a.update_golden:
            update_golden(golden, out)
            print(f"[capture_real_turn] golden updated: {golden}")
            return 0
        if not golden.is_dir():
            print(f"[capture_real_turn] BLOCKED: golden missing: {golden}", file=sys.stderr)
            return 3
        ok = compare_golden(golden, out)
        print(f"[capture_real_turn] {'PASS' if ok else 'FAIL'} case={a.case} golden={golden} actual={out}")
        return 0 if ok else 1
    except Blocked as exc:
        print(f"[capture_real_turn] BLOCKED: {exc}", file=sys.stderr)
        return 3


if __name__ == "__main__":
    sys.exit(main())
