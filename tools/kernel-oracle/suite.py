#!/usr/bin/env python3
"""Oracle/golden matrix suite runner (lane V1).

Suites (comma separated via --suite or -Suite in run_oracle.ps1):
  real-erbc       Kotlin reference capture over the real program.erbc four-piece
                  (fixtures/kernel-m0/real-erbc/pointer.json) compared to the
                  committed golden in fixtures/kernel-golden/m0-real-erbc/<id>/.
                  With --scope both (default) also runs the Rust real-erbc driver
                  (--rust-driver, e.g. crates/rusera-kernel-ffi/target/.../m0_real_driver)
                  and compares its output to the same golden.  Without a driver the
                  Rust leg is recorded BLOCKED (exit 3), never skipped.
  real-turn       Game-turn capture framework over the real program.erbc: cases in
                  fixtures/kernel-m0/real-turn/cases.json (entry / --pre / --sets /
                  --addchara / --inputs / --args).  Cases flagged "gap" carry a
                  known blocker and are reported BLOCKED with the recorded reason.
  desktop-turn    Desktop Kotlin ScriptPump real-turn goldens (schema
                  kernel-oracle-real-turn/v1 in fixtures/kernel-golden/real-turn/<case>/):
                  re-runs capture_real_turn.py --verify and compares UTF-16LE hex
                  events/state/console against the committed golden.
  real-turn-rust  Rust realturn-driver leg over the desktop real-turn goldens
                  (fixtures/kernel-golden/real-turn/<case>/, schema
                  kernel-oracle-real-turn/v1): runs the driver on the real erbc,
                  saves events.jsonl/state.json/capture.json/blocked.json under
                  tools/kernel-oracle/build/suite/real-turn-rust/<case>/actual-rust/
                  and compares the UTF-16LE text stream via compare_real_turn.py.
                  Driver lookup: --real-turn-driver > RUSERA_REALTURN_DRIVER >
                  $CARGO_TARGET_DIR/release/realturn-driver[.exe] >
                  workspace-android/crates/target/release/realturn-driver[.exe].
                  A missing golden/driver or a driver BLOCKED (exit 2) is reported
                  BLOCKED (never green). Known state: the real erbc currently blocks
                  in Session::open at CLEARLINE (pc 8578, flat stmt 9358), 0 events.
  builtins-sql-escape  Re-runs gen_sql_escape_vectors.py --check: regenerates the
                  SQL_ESCAPE pure-value vectors from core-vm Builtins.registry and
                  diffs against tools/kernel-oracle/vectors/builtins/sql_escape_vectors.tsv.
  errors          Error-family oracle: (1) re-runs gen_error_vectors.py --check (gen_error_vectors.py --lib-dir via --error-lib-dir)
                (2) Rust error-text table leg tools/kernel-oracle/error-runner matches live ERROR_TEXTS
  mod             M5b/K8b WASM-only mod runtime golden vectors: replays
                  fixtures/kernel-vectors/mod/manifest.tsv (119 steps / 11 e2e
                  cases from crates/rusera-mod-wasm/tests/e2e.rs) through the
                  Rust mod-vectors harness (tools/kernel-oracle/mod-runner,
                  wasmi + ModRuntime) and compares each step's observation as a
                  JSON subset.  Runner lookup: --mod-runner > RUSERA_MOD_RUNNER >
                  cargo run --offline --manifest-path tools/kernel-oracle/mod-runner/Cargo.toml.
                  Missing runner/wasm/manifest -> BLOCKED (exit 3), any FAIL ->
                  FAIL (exit 1), never SKIP-green.
builtins-dt     DataTable value-arg oracle: (1) re-runs gen_dt_vectors.py --check
over the 8 dt_*.tsv (202 rows, Kotlin live registry); (2) replays
                  them sequentially through the Rust dt-vectors harness
                  (tools/kernel-oracle/dt-runner) and compares values + exception
text.  Rust leg is currently FAIL 198/202 (3 message-drift
                  groups, see CONTRACT-RUST-KERNEL-WAVE2.md section 24); FAIL is
                  reported as-is, never hidden.
  opcode-matrix   Builds the "covered vs missing vector" ledger from
                  docs/agent/RECON-K0-OPCOV.csv + RECON-K0-OPCOV.md fixture table +
                  fixtures/kernel-vectors/* + golden/case inventories; writes
                  tools/kernel-oracle/matrix.md and prints a summary.
  blocked-semantics  Self-test of the SKIP-is-not-green semantics: compare_golden
                  equal=0 / mutated=1 / usage=2 / missing golden|actual=3;
                  capture_m0 missing fixture/lib=3; capture_real_erbc missing dir,
                  decoy dir (size mismatch)=3, unknown entry=2.

Suites may be given as comma separated names or `all` (every suite below).
Exit codes: 0 all suites PASS; 1 any FAIL; 3 any BLOCKED (and no FAIL); 2 usage.

Policy: a missing golden, missing actual capture, missing real-erbc artifact or
missing Rust driver is reported BLOCKED and yields a non-zero exit code.  Nothing
missing is ever counted green.

``--allow-manifest-drift`` is a narrow explicit exemption for manifest.txt only
(build-path/fingerprint text changes across rebuild hosts); program.erbc /
program.meta / program.stmt.idx must still match pointer.json byte-for-byte. It
never writes fixtures/pointer.json and the warning is printed to the report.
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
import tempfile
from datetime import datetime
from pathlib import Path
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from oracle_paths import (  # noqa: E402
    BlockedError,
    RUSERA_ANDROID,
    EXIT_BLOCKED,
    EXIT_FAIL,
    EXIT_OK,
    EXIT_USAGE,
    find_java,
    load_pointer,
    report_blocked,
    require_vmdbg_lib,
    resolve_game_root,
    verify_real_erbc,
)

TOOLS = Path(__file__).resolve().parent
ROOT = RUSERA_ANDROID
REPO = ROOT.parent  # worktree root (docs/agent lives here, not under workspace-android/)
FIXTURES = ROOT / "fixtures"
GOLDEN = FIXTURES / "kernel-golden"
VECTORS = FIXTURES / "kernel-vectors"
BUILD = TOOLS / "build" / "suite"
PY = sys.executable

PASS, FAIL, BLOCKED, INFO = "PASS", "FAIL", "BLOCKED", "INFO"


class Result:
    def __init__(self, suite: str, name: str) -> None:
        self.suite = suite
        self.name = name
        self.checks: list[tuple[str, str, str]] = []  # (check, status, detail)
        self.notes: list[str] = []
        # W21-L1：real-turn-rust KPI（first_diff/prefix/step/events/executed/kernel_status），
        # 随 as_dict 进 --json-out，并由 render_report 汇总成 KPI 段。
        self.metrics: dict[str, Any] = {}

    def add(self, check: str, status: str, detail: str = "") -> None:
        self.checks.append((check, status, detail))

    @property
    def status(self) -> str:
        st = [c[1] for c in self.checks]
        if FAIL in st:
            return FAIL
        if BLOCKED in st:
            return BLOCKED
        return PASS

    def as_dict(self) -> dict[str, Any]:
        return {
            "suite": self.suite,
            "name": self.name,
            "status": self.status,
            "checks": [{"check": c, "status": s, "detail": d} for c, s, d in self.checks],
            "notes": self.notes,
            "metrics": self.metrics,
        }


def _run(cmd: list[str], timeout: float | None = None, env: dict[str, str] | None = None) -> tuple[int, str, str]:
    proc = subprocess.run(
        cmd,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        env=env,
        timeout=timeout,
    )
    return proc.returncode, proc.stdout or "", proc.stderr or ""


def _tail(text: str, n: int = 6) -> str:
    lines = [ln for ln in text.strip().splitlines() if ln.strip()]
    return " | ".join(lines[-n:])[:600]


def _load_cases(manifest: Path) -> list[dict[str, Any]]:
    obj = json.loads(manifest.read_text(encoding="utf-8"))
    if obj.get("schema") != "kernel-oracle-cases/v1":
        raise ValueError(f"bad cases schema: {manifest}")
    return list(obj["cases"])


def _capture_case_args(case: dict[str, Any], real_erbc: str | None, game: str | None) -> list[str]:
    args = ["--entry", case["entry"]]
    if real_erbc:
        args += ["--real-erbc", real_erbc]
    if game:
        args += ["--game", game]
    for key in ("pre", "sets", "addchara", "inputs", "args"):
        if case.get(key):
            args += [f"--{key}", str(case[key])]
    if case.get("columns"):
        args += ["--columns", str(case["columns"])]
    if case.get("steps"):
        args += ["--steps", str(case["steps"])]
    if case.get("timeout"):
        args += ["--timeout", str(case["timeout"])]
    if case.get("strict_digest"):
        args.append("--strict-digest")
    return args


def _compare(script: str, golden: Path, actual: Path, extra: list[str] | None = None) -> tuple[int, str, str]:
    cmd = [PY, str(TOOLS / script), "--golden", str(golden), "--actual", str(actual)] + (extra or [])
    return _run(cmd)


def _capture_real(args: list[str]) -> tuple[int, str, str]:
    return _run([PY, str(TOOLS / "capture_real_erbc.py")] + args)


def run_capture_suite(
    suite: str,
    manifest: Path,
    real_erbc: str | None,
    game: str | None,
    update_golden: bool,
    rust_driver: str | None,
    scope: str,
    allow_manifest_drift: bool = False,
) -> list[Result]:
    results: list[Result] = []
    try:
        cases = _load_cases(manifest)
    except Exception as exc:  # noqa: BLE001
        r = Result(suite, "cases.json")
        r.add("load", BLOCKED if isinstance(exc, FileNotFoundError) else FAIL, str(exc))
        return [r]
    try:
        real_info = verify_real_erbc(real_erbc, allow_manifest_drift=allow_manifest_drift)  # always verify real erbc for these suites
        _ = real_info, resolve_game_root(game), require_vmdbg_lib()
    except BlockedError as exc:
        r = Result(suite, "prerequisites")
        r.add("real-erbc/game/vmdbg artifacts", BLOCKED, str(exc))
        return [r]
    if real_info.get("manifest_drift"):
        wr = Result(suite, "manifest-drift")
        for warning in real_info.get("warnings", []):
            wr.add("manifest.txt drift (--allow-manifest-drift)", INFO, warning)
            print(f"WARNING: {warning}", file=sys.stderr)
        wr.notes.append("three primary artifacts match pointer.json; manifest.txt path/fingerprint text only")
        results.append(wr)

    golden_base = GOLDEN / ("m0-real-erbc" if suite == "real-erbc" else "real-turn")
    for case in cases:
        cid = case["id"]
        res = Result(suite, cid)
        golden_dir = GOLDEN / case.get("golden", str(golden_base.relative_to(GOLDEN) / cid))
        if case.get("gap") and not golden_dir.is_dir():
            res.add("golden", BLOCKED, f"known gap: {case.get('reason', 'unspecified')}")
            res.notes.append(f"gap={case.get('reason', '')}")
            results.append(res)
            continue
        if not golden_dir.is_dir() or not (golden_dir / "events.jsonl").is_file() or not (golden_dir / "state.json").is_file():
            if update_golden:
                rc, out, err = _capture_real(_capture_case_args(case, real_erbc, game) + ["--out", str(golden_dir)])
                if rc != 0:
                    status = BLOCKED if rc == EXIT_BLOCKED else FAIL
                    res.add("golden capture (--update-golden)", status, f"rc={rc} {_tail(out + err)}")
                    results.append(res)
                    continue
                res.add("golden capture (--update-golden)", PASS, str(golden_dir))
            else:
                res.add("golden", BLOCKED, f"golden missing: {golden_dir} (run --update-golden to capture)")
                results.append(res)
                continue
        else:
            res.add("golden", PASS, str(golden_dir))

        # Kotlin leg: re-capture into build dir and compare with golden.
        actual_dir = BUILD / suite / cid / "actual-kotlin"
        if actual_dir.exists():
            shutil.rmtree(actual_dir)
        actual_dir.mkdir(parents=True, exist_ok=True)
        rc, out, err = _capture_real(_capture_case_args(case, real_erbc, game) + ["--out", str(actual_dir)])
        if rc != 0:
            status = BLOCKED if rc == EXIT_BLOCKED else FAIL
            res.add("kotlin capture", status, f"rc={rc} {_tail(out + err)}")
        else:
            crc, cout, cerr = _compare("compare_golden.py", golden_dir, actual_dir)
            if crc == 0:
                res.add("kotlin capture == golden", PASS, cout.strip().splitlines()[-1] if cout.strip() else "")
            elif crc == EXIT_BLOCKED:
                res.add("kotlin capture == golden", BLOCKED, _tail(cout + cerr))
            else:
                res.add("kotlin capture == golden", FAIL, f"rc={crc} {_tail(cout + cerr)}")

        # Declared expected return value (when given) must match the landed golden state.
        if case.get("expect_return_int") is not None:
            try:
                got = json.loads((golden_dir / "state.json").read_text(encoding="utf-8")).get("return_int")
                want = int(case["expect_return_int"])
                res.add("expect_return_int", PASS if got == want else FAIL, f"want={want} got={got}")
            except Exception as exc:  # noqa: BLE001
                res.add("expect_return_int", FAIL, str(exc))

        # Rust leg.
        if scope == "kotlin":
            res.add("rust real-erbc driver", INFO, "scope=kotlin (Rust leg not verified in this run)")
        elif not rust_driver:
            res.add("rust real-erbc driver", BLOCKED, "no --rust-driver given; Rust real-erbc leg not verified")
        elif not Path(rust_driver).is_file():
            res.add("rust real-erbc driver", BLOCKED, f"rust driver not found: {rust_driver}")
        else:
            rust_out = BUILD / suite / cid / "actual-rust"
            if rust_out.exists():
                shutil.rmtree(rust_out)
            rust_out.mkdir(parents=True, exist_ok=True)
            rcmd = [str(Path(rust_driver)), "--fixture", str(verify_real_erbc(real_erbc, allow_manifest_drift=allow_manifest_drift)["dir"]), "--out", str(rust_out), "--func", case["entry"]]
            if case.get("max_instr_per_call"):
                rcmd += ["--max-instr-per-call", str(case["max_instr_per_call"])]
            rrc, rout, rerr = _run(rcmd, timeout=float(case.get("rust_timeout", 1800)))
            if rrc != 0:
                res.add("rust real-erbc run", BLOCKED if rrc == 2 else FAIL, f"rc={rrc} {_tail(rout + rerr)}")
            elif not (rust_out / "events.jsonl").is_file() or not (rust_out / "state.json").is_file():
                res.add("rust real-erbc run", BLOCKED, f"driver exited 0 without events.jsonl/state.json in {rust_out}: {_tail(rout + rerr)}")
            else:
                crc, cout, cerr = _compare("compare_golden.py", golden_dir, rust_out, ["--ignore-executed-counts"])
                if crc == 0:
                    res.add("rust real-erbc == golden", PASS, cout.strip().splitlines()[-1] if cout.strip() else "")
                elif crc == EXIT_BLOCKED:
                    res.add("rust real-erbc == golden", BLOCKED, _tail(cout + cerr))
                else:
                    res.add("rust real-erbc == golden", FAIL, f"rc={crc} {_tail(cout + cerr)}")

        if case.get("notes"):
            res.notes.append(str(case["notes"]))
        results.append(res)
    return results


# --------------------------------------------------------------------------
# opcode-matrix
# --------------------------------------------------------------------------

def _count_lines(path: Path, comment: str = "#") -> int:
    if not path.is_file():
        return 0
    n = 0
    for ln in path.read_text(encoding="utf-8", errors="replace").splitlines():
        if ln.strip() and not ln.startswith(comment):
            n += 1
    return n


def _vector_inventory() -> dict[str, int]:
    inv: dict[str, int] = {}
    if not VECTORS.is_dir():
        return inv
    for d in sorted(p for p in VECTORS.iterdir() if p.is_dir()):
        files = [f for f in d.rglob("*") if f.is_file()]
        inv[d.name] = len(files)
    return inv


def _exec_vector_cases() -> int:
    return _count_lines(VECTORS / "exec-m3" / "manifest.tsv") - 1  # minus header row


def _load_opcov() -> tuple[list[dict[str, str]], dict[str, int]]:
    import csv
    import collections

    csv_path = REPO / "docs" / "agent" / "RECON-K0-OPCOV.csv"
    if not csv_path.is_file():
        return [], {}
    with csv_path.open("r", encoding="utf-8-sig") as f:
        rows = list(csv.DictReader(f))
    tally = collections.Counter(r["supported_by_exec_m0"] for r in rows)
    return rows, dict(tally)


def _fixture_table() -> dict[int, tuple[int, int, str]]:
    """opcode -> (small_count, big_count, coverage_text).

    Primary source: RECON-K0-OPCOV.md §7 prose line "夹具实际覆盖：small ... 11 种 opcode（SET 13、PRINT 7...）, big ... 9 种 opcode（...）"
    giving the complete small/big histograms (the following table only lists real Top20 rows).
    Fallback: the section 7 Top20 table when prose parsing yields nothing.
    """
    md = REPO / "docs" / "agent" / "RECON-K0-OPCOV.md"
    out: dict[int, tuple[int, int, str]] = {}
    if not md.is_file():
        return out
    txt = md.read_text(encoding="utf-8", errors="replace")
    name_to_opcode: dict[str, int] = {}
    csv_path = REPO / "docs" / "agent" / "RECON-K0-OPCOV.csv"
    if csv_path.is_file():
        import csv as _csv
        with csv_path.open("r", encoding="utf-8-sig") as f:
            for r in _csv.DictReader(f):
                name_to_opcode[r["name"].strip()] = int(r["opcode"])
    # prose: 夹具实际覆盖：small `erbc-out` **11 种** opcode（`SET 13`、`PRINT 7`、...）；big ...（...）
    idx = txt.find("夹具实际覆盖")
    seg = txt[idx:idx + 1200] if idx >= 0 else txt
    hist: dict[str, dict[str, int]] = {"small": {}, "big": {}}
    for which in ("small", "big"):
        m = re.search(which + r"[^（\n]*?种\*\*\s*opcode（([^）\n]*)）", seg)
        if not m:
            continue
        for item in m.group(1).split("、"):
            item = item.replace("`", "").strip()
            mm = re.match(r"([A-Za-z_][A-Za-z0-9_]*)\s+([\d,]+)", item)
            if mm and mm.group(1) in name_to_opcode:
                hist[which][mm.group(1)] = int(mm.group(2).replace(",", ""))
    for name in set(hist["small"]) | set(hist["big"]):
        op = name_to_opcode.get(name)
        if op is None:
            continue
        s = hist["small"].get(name, 0)
        b = hist["big"].get(name, 0)
        if s > 0 or b > 0:
            out[op] = (s, b, "有（夹具出现）")
    if out:
        return out
    pat = re.compile(r"^\|\s*\d+\s*\|\s*(\d+)\s*\|\s*(\S+)\s*\|\s*([\d,]+)\s*\|\s*([\d.]+)%\s*\|\s*(\d+)\s*\|\s*(\d+)\s*\|\s*(.*?)\s*\|\s*$")
    for ln in txt.splitlines():
        m = pat.match(ln)
        if m:
            small, big = int(m.group(5)), int(m.group(6))
            if small > 0 or big > 0:
                out[int(m.group(1))] = (small, big, m.group(7))
    return out


def _recon_static_support() -> str:
    md = REPO / "docs" / "agent" / "RECON-K0-OPCOV.md"
    if not md.is_file():
        return ""
    txt = md.read_text(encoding="utf-8", errors="replace")
    m1 = re.search(r"全量指令静态支持 \*\*([\d,]+) / ([\d,]+) = ([\d.]+)%\*\*", txt)
    m2 = re.search(r"可执行函数占比\*\*（函数内所有指令均被静态接受）：\*\*([\d,]+) / ([\d,]+) = ([\d.]+)%\*\*", txt)
    parts = []
    if m1:
        parts.append(f"全量指令静态支持 {m1.group(1)} / {m1.group(2)} = {m1.group(3)}%")
    if m2:
        parts.append(f"可执行函数 {m2.group(1)} / {m2.group(2)} = {m2.group(3)}%")
    return "；".join(parts)


def build_matrix() -> tuple[str, dict[str, Any]]:
    rows, tally = _load_opcov()
    fx = _fixture_table()
    total_instr = sum(int(r["count"]) for r in rows)
    by_status: dict[str, int] = {}
    for r in rows:
        by_status[r["supported_by_exec_m0"]] = by_status.get(r["supported_by_exec_m0"], 0) + int(r["count"])

    fixt = [r for r in rows if r["opcode"] in {str(k) for k in fx}]
    stat = {
        "real_opcodes": len(rows),
        "real_instr": total_instr,
        "support_tally": tally,
        "support_instr": by_status,
        "fixture_opcodes": sorted(fx.keys()),
        "fixture_opcode_count": len(fx),
    }

    now = datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    lines: list[str] = []
    w = lines.append
    w("# rusera kernel oracle/golden matrix (lane V1, generated)")
    w("")
    w(f"Generated: {now} by `tools/kernel-oracle/suite.py --suite opcode-matrix`. Do not hand-edit; regenerate.")
    w("")
    w("## 1. 真实语料 opcode 覆盖（RECON-K0-OPCOV.csv）")
    w("")
    w(f"- 真实 opcode 种类: **{len(rows)}**，指令总数: **{total_instr:,}**")
    w("- 适配器静态支持分布（种类 / 指令数）：")
    for k in sorted(tally):
        w(f"  - `{k}`: {tally[k]} 种 / {by_status.get(k, 0):,} 条")
    w("- CSV `supported_by_exec_m0` 是 RECON 静态适配表的逐 opcode 归类（yes/partial/no/n/a）；n/a 121 种均为计数 0 的 opcode。")
    w(f"- RECON 摘要（静态适配口径）: {_recon_static_support() or '(未解析到)'}")
    w("")
    w("## 2. 夹具覆盖（fixtures/kernel-m0/erbc-out small + erbc-out-big big）")
    w("")
    w(f"- small+big 合并去重出现 **{len(fx)} 种** opcode（来源：RECON-K0-OPCOV.md §7 夹具实际覆盖散文行）。")
    w("- 与真实语料 Top20（按 count 降序）的对照：")
    w("")
    w("| 真实排名 | opcode | name | 真实 count | 真实 pct | small | big | 夹具/向量口径 |")
    w("|---:|---:|---|---:|---:|---:|---:|---|")
    ranked = sorted(rows, key=lambda r: int(r["count"]), reverse=True)
    top = ranked[:20]
    for i, r in enumerate(top, 1):
        op = int(r["opcode"])
        s, b, cov = fx.get(op, (0, 0, "无（夹具零出现）"))
        w(f"| {i} | {op} | {r['name']} | {int(r['count']):,} | {float(r['pct_of_stmts']):.4f}% | {s} | {b} | {cov} |")
    w("")
    w("### 2.1 被夹具覆盖的 opcode（small/big）")
    w("")
    for op, (s, b, _) in sorted(fx.items()):
        nm = next((r["name"] for r in rows if int(r["opcode"]) == op), "?")
        w(f"- {op} `{nm}`: small={s}, big={b}")
    w("")
    w("### 2.2 真实高频且夹具为零（需要新向量，count 降序前 40）")
    w("")
    shown = 0
    for r in ranked:
        op = int(r["opcode"])
        if int(r["count"]) > 0 and op not in fx:
            shown += 1
            w(f"- #{shown} {op} `{r['name']}` count={int(r['count']):,} status={r['supported_by_exec_m0']}")
            if shown >= 40:
                break
    w("")
    w("## 3. 现有向量面（fixtures/kernel-vectors + golden）")
    w("")
    inv = _vector_inventory()
    w("| 向量集 | 文件数 | 说明 |")
    w("|---|---:|---|")
    desc = {
        "builtins": "内置函数纯值对拍（pure_vectors.tsv）",
        "errors": "错误族 oracle 向量（manifest.tsv + 21 case 的 .erb/.json；Kotlin 实跑生成，见 §3.5）",
        "exec-m3": "exec oracle 向量（manifest.tsv + 74 cases sources/expected）",
        "number-format": "数字格式化（float/精度）",
        "save": "存档 M4 基础向量",
        "save-m4b": "存档 M4b 向量（inputs/gen/expected/manifest）",
        "save-m4c": "存档 M4c 向量",
        "save-m4d": "存档 M4d 向量",
        "text-rng": "文本折行/RNG 向量",
        "vars": "变量（含 CHARA/数组等）",
        "vars-float": "浮点变量",
        "mod": "M5b/K8b WASM-only mod 运行时金标向量（119 步 / 11 e2e 用例，mod-vectors wasmi 回放）",
    }
    for d in sorted(inv):
        w(f"| {d} | {inv[d]} | {desc.get(d, '')} |")
    w("")
    w(f"- exec-m3 用例数（manifest.tsv 去注释去表头）: **{_exec_vector_cases()}**")
    w("")
    w("### 3.1 真实 erbc golden（fixtures/kernel-golden/m0-real-erbc）")
    w("")
    real_dir = GOLDEN / "m0-real-erbc"
    if real_dir.is_dir():
        for d in sorted(p for p in real_dir.iterdir() if p.is_dir()):
            cap = d / "capture.json"
            if cap.is_file():
                c = json.loads(cap.read_text(encoding="utf-8"))
                w(f"- `{d.name}`: entry={c.get('entry')} events={c.get('events')} return_int={c.get('return_int')} engine={c.get('engine')}")
    else:
        w("- （无）")
    w("")
    w("### 3.2 真实回合 golden（fixtures/kernel-golden/real-turn）")
    w("")
    rt_dir = GOLDEN / "real-turn"
    if rt_dir.is_dir():
        dirs = sorted(p for p in rt_dir.iterdir() if p.is_dir() and (p / "capture.json").is_file())
        w(f"- golden 目录数（含 capture.json）: {len(dirs)} {[p.name for p in dirs]}")
        for d in dirs:
            try:
                c = json.loads((d / "capture.json").read_text(encoding="utf-8"))
            except Exception:  # noqa: BLE001
                continue
            schema = c.get("schema", "?")
            if schema == "kernel-oracle-real-turn/v1":
                ev = _count_lines(d / "events.jsonl") if (d / "events.jsonl").is_file() else 0
                corpus = c.get("corpus", {})
                w(
                    f"  - `{d.name}` (desktop ScriptPump, {schema}): status={c.get('status')} screens={c.get('screens')} "
                    f"events_lines={ev} script_sha256={str(c.get('script', {}).get('sha256', ''))[:16]} "
                    f"stop_on={c.get('stop_on')!r} erb_files={corpus.get('erb_files')} csv_files={corpus.get('csv_files')} "
                    f"erbc_program_sha256={str(c.get('metadata', {}).get('program_sha256', ''))[:16]} "
                    f"corpus_source={corpus.get('source_dir')}"
                )
            else:
                w(f"  - `{d.name}` (legacy vmdbg capture): entry={c.get('entry')} events={c.get('events')} return_int={c.get('return_int')}")
        if any(json.loads((p / "capture.json").read_text(encoding="utf-8")).get("schema") == "kernel-oracle-real-turn/v1"
               for p in dirs if (p / "capture.json").is_file()):
            w("")
            w("- 复现：`python tools/kernel-oracle/capture_real_turn.py --case <case> --verify`（需 `:desktop:installDist` + JDK17 + kotlinc jars）。")
            w("- 确定性口径：events.jsonl / state.json / console/*.txt.hex 逐字节比对，只对开机字典装载计时 `用时<N>毫秒` 做掩码（core-vm 宿主时钟不可注入，见 capture_real_turn.py VOLATILE_PATTERNS）；capture.json 比对结构字段（脚本 sha、erbc 产物 sha、语料计数、metadata.functions），忽略时间戳/主机名/路径。")
            w("- 语料根：golden 由含完整 CSV 的 `eraTW4.981-261116-EAGLOV3` 副本采集（canonical 计划根在本机 CSV/ 为空目录，采集时走 `--corpus-root`）。")
            w("- 用例口径：`title-newgame-firstscreen` = BEGIN TITLE→新游戏→首屏（停在第1日，33 屏/13 次脚本输入，19,221 events）；`title-newgame-rest-to-8am` = 首屏后点「休憩」17 次（16×403 + 402/100 确认）到次日 8:00 前菜单屏（42 屏/16 次脚本输入，35,964 events）。脚本与 stop-on 按 case 写在 `capture_real_turn.py` 的 `CASE_DEFAULTS`，`--verify` 不传参数即可复现。两者均由 Kotlin 桌面泵 ScriptPump 无 wgpu 采集，UTF-16LE hex。")
    else:
        w("- 尚无 golden：框架已建（fixtures/kernel-m0/real-turn/cases.json），受 K1/K4 + 游戏 CSV 初始化进度限制。")
    w("")
    w("### 3.3 SQL_ESCAPE 纯值向量（tools/kernel-oracle/vectors/builtins）")
    w("")
    sql_vec = TOOLS / "vectors" / "builtins" / "sql_escape_vectors.tsv"
    if sql_vec.is_file():
        rows = _count_lines(sql_vec)
        w(f"- `sql_escape_vectors.tsv`: {rows} 条（含 0 参/2 参 arity 报错 E: 行）；生成器 `tools/kernel-oracle/sql-escape/GenSqlEscapeVectors.kt`，驱动入口 `gen_sql_escape_vectors.py [--check]`，suite `builtins-sql-escape` 现算现比。")
        w("- 口径：与 `pure_vectors.tsv` 同列格式（`name\\targs\\tresult`，UTF-16LE hex），直接调用活注册表 `Builtins.registry[\"SQL_ESCAPE\"]` 的 eval + checkArity。")
        w("- 缺口：core-vm 自带的 `BuiltinPureVectorsTest.kt` CASES 仍未含 SQL_ESCAPE（lane w2-oracle 禁改 core-vm），故补在独立文件；如后续允许改 core-vm，可把本文件的用例并入 CASES 并删除本独立生成器。")
    else:
        w("- 尚无 sql_escape_vectors.tsv（跑 `python gen_sql_escape_vectors.py`）。")
    w("")
    w("### 3.4 DataTable 值参 pure 向量（tools/kernel-oracle/vectors/builtins/dt_*.tsv）")
    w("")
    dt_dir = TOOLS / "vectors" / "builtins"
    dt_files = sorted(dt_dir.glob("dt_*.tsv")) if dt_dir.is_dir() else []
    if dt_files:
        dt_total = 0
        dt_names: list[str] = []
        for p in dt_files:
            try:
                rws = [
                    ln for ln in p.read_text(encoding="utf-8").splitlines()
                    if ln and not ln.startswith("#")
                ]
            except Exception:  # noqa: BLE001
                rws = []
            dt_total += len(rws)
            for ln in rws:
                cols = ln.split("\t")
                if len(cols) >= 2 and cols[1] not in dt_names:
                    dt_names.append(cols[1])
        w(f"- 文件数: **{len(dt_files)}**，向量行数: **{dt_total}**，覆盖函数名: **{len(dt_names)}**（{', '.join(dt_names)}）。")
        w("- 生成器: `tools/kernel-oracle/gen/GenDtVectors.kt`（编到 `gen/build/dt`），驱动入口 `gen_dt_vectors.py [--check]`，直接调活 Kotlin `Builtins.registry` 的 DataTable handler（非手抄）；TSV 四列 `step\\tfunction\\targs\\tresult`，`N` 表示省略参数，结果 `E:<class>:<utf16le-message-hex>` 保留异常类与消息原文。")
        w("- 时钟/行号口径: 固定时钟 epochMillis=1700000000000 / zoneId=UTC → `HostDateTime.ticks = (1700000000000 + 62135596800000) * 10000 = 638355968000000000`；`DT_ROW_ADD` 成功返回值观测为 `ticks + n` 单调递增，失败/被拒的调用是否消耗 id 也由实跑向量记录。")
        w("- Rust 腿: `tools/kernel-oracle/dt-runner`（独立 Cargo 包 `dt-vectors`，空 `[workspace]` 不碰 `crates/Cargo.toml`）逐文件新建 `StatefulState` + 固定 `ClockPort`，顺序重放同文件全部行；成功值 `I:<i64>`/`S:<utf16le-hex>`/`F:<raw-bits-hex>` 精确比较，Kotlin `CodeEE` 对 Rust `ErbError::Code kind=Other` 消息逐字节比较，`IllegalStateException`/`ClassCastException` 对 Rust `ErbError::Internal`（允许剥离 Rust helper 的 `<fn>: ` 前缀）。")
        w("- Suite: `builtins-dt`（`suite.py --suite builtins-dt` / `run_oracle.ps1 -Suite builtins-dt`）两检查：① Kotlin 生成器 `--check` 回归；② Rust `dt-vectors` 素重放对比（查找顺序 `--dt-runner` > `RUSERA_DT_RUNNER` > `cargo run`，缺 cargo 报 BLOCKED）。")
        w(f"- 当前实测（不伪绿，2026-12-19）: Kotlin 腿 `PASS`（{len(dt_files)} 文件 / {dt_total} 行 == 活生成器）；Rust 腿 `PASS` {dt_total}/{dt_total}（含 `dt_column_remove.tsv`，w2-builtins2 对齐 4 条异常/报错文案后由 198/202 → 202/202）。")
    else:
        w("- 尚无 dt_*.tsv（跑 `python gen_dt_vectors.py`）。")
    w("")
    w("### 3.5 错误族 oracle 向量（fixtures/kernel-vectors/errors）")
    w("")
    w("- 文件: `cases/*.erb` + `cases/*.json`（21 case）+ `manifest.tsv`（43 个文件）；schema `rusera-kernel-error-vector/v1`。")
    w("- 生成器: `tools/kernel-oracle/gen/GenErrorVectors.kt`（JVM `ProcessRuntime` 实跑每条 case，编译/运行异常链逐字段落盘）+ `gen_error_vectors.py [--check] [--lib-dir DIR]`（探测 `core-vm-jvm-*.jar`，缺失即 exit 3 BLOCKED，不假绿）。")
    w("- 口径: 期望值全部来自 Kotlin 实跑（不手抄）；文本统一 UTF-16LE hex；`error_class`/`error_message`/`cause_*` 是异常链原文，`error_line0` 是程序化 0 基行、`error_display_line` 是 displayLine（`line0+1`），`error_func`/`error_pc` 仅运行时抛点有。")
    w("- 覆盖族（21 case）：")
    w("  - 未定义变量（读/写）：`undef_var_read`、`undef_var_write` → 编译期 `StmtParseException`（L2/L3 逐字文案）。")
    w("  - 类型不匹配（字符串/浮点变量当整型）：`str_var_as_int`（compile_error）、`float_var_as_int`/`system_float_local_as_int`（已删：隐式转换成功，不抛错，另见 `coercion`）。")
    w("  - 编译期 define 错误：`undef_user_func_call`（定义为空集时）→ `CompileException`；运行时 `undef_user_func_call` → `CodeEE` 无位置。")
    w("  - 除零/模零：`float_div_by_zero_runtime`（`CodeEE L2/3 F DIVZERO pc9`，文案=表 `DivideByZero`）、`int_div_zero_warning`（ok，console `零除: 7 / 0`）。")
    w("  - 越界：`array_index_oob_read`/`write`、`system_array_index_oob`、`local_array_index_oob` → `CodeEE`，文案=Rust 表 `OoRVarArg`（参数 UARR/FLAG/LOCAL, 1, n）。")
    w("  - 调用/参数不匹配：`user_func_arg_count_mismatch`（CodeEE 无行号）、`user_func_arg_count_surplus`（ok，多余实参被忽略——与 C# 4.981 差异，见 §4）、`user_func_arg_type_mismatch`（CodeEE 无行号）、`builtin_arg_count_mismatch`（`ArgsCountNotMatches`：`POWER函数: 需要2个参数，但传入了1个`）、`builtin_arg_type_mismatch`（`函数参数类型错误：需要字符串`）。")
    w("  - TRYC 捕获：`tryc_catches_missing_func`（ok，console `CAUGHT\nDONE\n`）、`tryc_catches_call_arg_mismatch`（未捕获，错误穿透—Kotlin 差异，见 §4）、`tryc_does_not_catch_runtime_zerodiv`（error，console `IN\n`，DIVZERO L2/3）、`tryc_success_path`（ok，`CALLEE\nNO_CATCH\nDONE\n`）。")
    w("  - 宿主未接线：`host_not_wired_textbox`（`CodeEE L2/3 MAIN pc1`）。")
    w("  - coercion 对照：`user_func_arg_int_to_str_coerced`（ok：整数实参可转字符串形参）。")
    w("- Rust 腿: `tools/kernel-oracle/error-runner`（独立 Cargo 包 `error-vectors`，空 `[workspace]`，只依赖 `rusera-vm-tables`）：逐条读 `manifest.tsv`，把每个 `CodeEE` 消息与活表 `ERROR_TEXTS[].zhs` 做 `{0}`/`{1}`/… 模板匹配（参数回填一致才算命中），未入表的 6 条消息逐条列明 allowlist（`NOT_IN_TABLE`，附 case id，打印在输出里），并钉死 `DivideByZero`/`OoRVarArg`/`ArgsCountNotMatches` 三行表文案、4 个越界/arity 参数元组、TRYC/warning 的 status+console 形状。缺表且不在 allowlist → exit 1。")
    w("- Suite: `errors`（`suite.py --suite errors` / `run_oracle.ps1 -Suite errors`）：① Kotlin 生成器 `--check`；② Rust `error-vectors`（`--error-runner` > `RUSERA_ERROR_RUNNER` > `cargo run`）。实测（2026-12-20）：Kotlin PASS（43 文件 / 21 向量与活生成器一致）；Rust PASS（`total=21 codeee=13 table_matched=7 allowlisted=6 fail=0`）；合计 PASS=2 FAIL=0 BLOCKED=0。")
    w("- 遗留: 错误族目前没有 Rust 内核执行腿（无等价的 Rust `ExecVectorsCapture` 构建 Program IR；Rust 腿只验证错误文案表与行为形状，不验证 Rust 执行器在同输入下是否抛同一错误）；编译期错误族仅 3 条。")
    w("")
    w("## 4. 缺向量清单（按优先级）")
    w("")
    w("1. **P0 真实 erbc golden 的 Rust 腿**：Kotlin 腿已有 5 个实跑 golden（2 个 print 族 events：GETINFO_DLC_70=18、ADD_CUSTOM_MESSAGE_COM12=2；3 个 RETURN 常量 events=0），Rust `m0_real_driver` 未在 worktree 构建、未接线 `--rust-driver`，suite `--scope both` 下显式 BLOCKED。")
    w("2. **P0 逐 opcode 清扫向量**：夹具仅 11 opcode；Top20 中 10 种零出现（_JUMP_IF_FALSE/_JUMP_IF_TRUE/_EQ/_MOV_STR/_SET_STR/_EVAL_STR/SETCOLOR/DATA/_RETS/RESETCOLOR），无一有 opcode 级向量。需要每 opcode 至少 1 条 real erbc 指令级向量（可复用 exec-m3 覆盖的 opcode 语义，但需标出 opcode→case 映射）。")
    w("3. **P0 `_RETS`/`_CALL_BY_NAME`/动态 CALL**：数量大（13,484 / 1,461），文档标 TODO(verify)。")
    w("4. **P0 builtin 错误文案 + 行号**：pure_vectors.tsv 只覆盖纯值。已补：SQL_ESCAPE 19 条（§3.3）、DataTable 17 名 202 行异常原文（§3.4）、**错误族 21 case（§3.5，含 CodeEE 逐字文案/行号/函数/pc/异常链、TRYC 捕获与不捕获态、整数除零 warning、编译期 StmtParseException/CompileException）**，Rust 错误表腿 PASS。仍缺：错误族的 **Rust 内核执行腿**（Rust 执行器对同一输入应抛同一 `ErbError` 的对照；需 Rust 侧等价 `ExecVectorsCapture` 构建 Program IR，或给夹具补 `#DIM` 后走 erbcc）；另 **C# 4.981 差异待组长裁定**：① Kotlin TRYC 对「用户函数实参转换错」不捕获（C# 应可捕获）；② 用户函数多余实参被忽略（C# 应报「参数过多」）；③ 用户函数参数绑定 CodeEE 无行号/位置。")
    w("5. **P1 文本/折行**：text-rng 有 17 文件，但真实 erbc PRINTFORM+换行/宽度向量缺。")
    w("6. **P1 存档/Mod 向量**：save-m4b/c/d 已较全；**mod 向量已落地（本条原「最小落地」缺口收口）**：`fixtures/kernel-vectors/mod/manifest.tsv` 119 步 / 11 个 e2e 用例（`crates/rusera-mod-wasm/tests/e2e.rs` 金标行为），`tools/kernel-oracle/mod-runner`（独立包 `mod-vectors`，wasmi 2.0.6 + `ModRuntime`）逐步骤回放并做 JSON 子集比对，suite `mod` 接线（`--mod-runner` > `RUSERA_MOD_RUNNER` > `cargo run`，缺 runner/wasm/manifest→BLOCKED，不假绿）；实测 `[mod-vectors] total=119 pass=119 fail=0`（2026-12-20）。仍未覆盖：ENB 脚本入口（G1 缺口）与 Android 真机 wasmi 二进制同一性（TODO(verify)）。")
    w("7. **P1 真实回合 golden**：desktop ScriptPump 已捕获 `title-newgame-firstscreen`（BEGIN TITLE→新游戏→首屏，停在第1日，33 屏/13 次脚本输入）与 `title-newgame-rest-to-8am`（休憩 17 次到次日 8:00 前菜单屏，42 屏/16 次脚本输入），均 UTF-16LE hex、无 wgpu（见 §3.2）；Rust `realturn-driver` 在真实 erbc 上仍在 `Session::open` 的 `CLEARLINE`（pc 8578）BLOCKED，两 case 一致。SHOW_SHOP（TR_DB 未连）/EVENTFIRST（CALL on event function 兼容闸）/QOL_DB_INIT 仍未通，legacy `real-turn` cases 标 gap→BLOCKED。")
    w("8. **P1 legacy real-erbc/real-turn 腿依赖 vmdbg installDist**：本 worktree 需先 `./gradlew --configure-on-demand :tools:vmdbg:installDist`；缺失时 suite 报 BLOCKED（非 SKIP）。")
    w("")
    w("## 5. 给其他 lane 的向量口径")
    w("")
    w("- **位置**：真实 erbc 夹具指针 `fixtures/kernel-m0/real-erbc/pointer.json`（勿复制 400MB 到仓库）；golden 放 `fixtures/kernel-golden/<suite>/<case-id>/`（events.jsonl + state.json + capture.json）；向量目录按族建 `fixtures/kernel-vectors/<族>/`。")
    w("- **最小 golden 格式**：events.jsonl 行 `{\"seq\":N,\"kind\":\"print\",\"utf16le_hex\":\"...\"}` 或 `{\"seq\":N,\"kind\":\"newline\"}`，seq 从 0 连续；state.json 4 键 `return_int`(int), `rng_state_hex`(str), `pc`(int), `call_depth`(int)。文本一律 UTF-16LE hex。")
    w("- **新增向量三选一**：① 真实 erbc golden → 在 `fixtures/kernel-m0/real-erbc/cases.json` 加 case（id/entry/golden/args/notes）+ `capture_real_erbc.py --out ...` 抓 golden；② 真实回合 → 在 `fixtures/kernel-m0/real-turn/cases.json` 加 case（可用 pre/sets/addchara/inputs/args；未通标 gap+reason）；③ 纯值/语义 → 在 `docs/agent/RECON-K0-OPCOV.csv` 对应的 opcode 行补备注并在 `fixtures/kernel-vectors/<族>/` 加 manifest 行（照 exec-m3 manifest.tsv 列：case_id/group/dialect/entry/status/return_int/result_int/source_sha256/json_sha256/anchor/note）。")
    w("- **验收口径**：`run_oracle.ps1 -Suite all` 一条命令列全 suite PASS/FAIL/BLOCKED roster 与红项清单（退出码 0 全过 / 1 存在 FAIL / 3 存在 BLOCKED）；`builtins-dt` 单跑 `run_oracle.ps1 -Suite builtins-dt`。SKIP 不算绿：任何缺失 golden/driver/artifact 输出 `BLOCKED` 且 suite 退出非 0（3）；`--scope kotlin` 只验 Kotlin 腿并显式标 Rust 腿未验。")
    w("- **禁止手改** `fixtures/kernel-golden/**`、`fixtures/kernel-vectors/**` 产物：用 gen_* 脚本或 capture_real_erbc.py 重新生成（`fixtures/kernel-vectors/opcodes/sweep-matrix.tsv` 是生成件，`opcode_case_ids` 列由补向量的人通过 `gen_*` 或 `--opcode-case` 选项回填）。")
    w("")
    w("## 6. 逐 opcode 清扫台账（生成件）")
    w("")
    w("- `fixtures/kernel-vectors/opcodes/sweep-matrix.tsv`：全部真实 opcode 按 count 降序，列 `opcode/name/real_count/pct_of_stmts/supported_by_exec_m0/fixture_small/fixture_big/fixture_covered/needs_vector/opcode_case_ids/note`。`needs_vector=yes` 即缺 opcode 级向量。")
    w("")

    # opcode sweep ledger TSV (all real opcodes sorted by count desc)
    sweep_dir = VECTORS / "opcodes"
    sweep_dir.mkdir(parents=True, exist_ok=True)
    sweep = sweep_dir / "sweep-matrix.tsv"
    with sweep.open("w", encoding="utf-8", newline="\n") as f:
        f.write("# rusera kernel opcode sweep ledger (generated by tools/kernel-oracle/suite.py --suite opcode-matrix)\n")
        f.write("opcode\tname\treal_count\tpct_of_stmts\tsupported_by_exec_m0\tfixture_small\tfixture_big\tfixture_covered\tneeds_vector\topcode_case_ids\tnote\n")
        for r in ranked:
            op = int(r["opcode"])
            s, b, _ = fx.get(op, (0, 0, ""))
            covered = "yes" if (s > 0 or b > 0) else "no"
            needs = "yes" if (int(r["count"]) > 0 and covered == "no") else "no"
            note = str(r.get("notes", "")).replace("\t", " ").replace("\n", " ")
            if int(r["count"]) > 0 and covered == "yes":
                note = (note + "; fixture form minimal, verify all variants").strip("; ")
            f.write(f"{op}\t{r['name']}\t{r['count']}\t{r['pct_of_stmts']}\t{r['supported_by_exec_m0']}\t{s}\t{b}\t{covered}\t{needs}\t\t{note}\n")
    return "\n".join(lines) + "\n", stat


def run_opcode_matrix() -> list[Result]:
    r = Result("opcode-matrix", "matrix")
    try:
        md, stat = build_matrix()
        out = TOOLS / "matrix.md"
        out.write_text(md, encoding="utf-8")
        r.add("matrix.md", PASS, f"{out} ({out.stat().st_size} bytes)")
        r.notes.append(json.dumps(stat, ensure_ascii=False))
    except Exception as exc:  # noqa: BLE001
        r.add("matrix.md", FAIL, str(exc))
    return [r]


# --------------------------------------------------------------------------
# blocked-semantics self-test
# --------------------------------------------------------------------------

def run_blocked_semantics(real_erbc: str | None, allow_manifest_drift: bool = False) -> list[Result]:
    r = Result("blocked-semantics", "exit-codes")
    tmp = Path(tempfile.mkdtemp(prefix="oracle-selftest-", dir=str(BUILD)))

    def expect(label: str, expect_rc: int, rc: int, out: str, err: str, phrase: str | None = None) -> None:
        ok = rc == expect_rc and (phrase is None or phrase in (out + err))
        r.add(label, PASS if ok else FAIL, f"expected rc={expect_rc} got rc={rc}" + (f" phrase={phrase!r}" + (" found" if phrase and phrase in (out + err) else " NOT found") if phrase else ""))

    # compare_golden
    golden = GOLDEN / "m0"
    rc, out, err = _compare("compare_golden.py", golden, golden)
    expect("compare equal -> 0", 0, rc, out, err)
    bad = tmp / "bad-state"
    shutil.copytree(golden, bad)
    st = json.loads((bad / "state.json").read_text(encoding="utf-8"))
    st["return_int"] = int(st["return_int"]) + 1
    (bad / "state.json").write_text(json.dumps(st, separators=(",", ":")), encoding="utf-8")
    rc, out, err = _compare("compare_golden.py", golden, bad)
    expect("compare mutated state -> 1", 1, rc, out, err)
    rc, out, err = _compare("compare_golden.py", golden, tmp / "no-such-actual")
    expect("compare missing actual -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")
    rc, out, err = _compare("compare_golden.py", tmp / "no-such-golden", golden)
    expect("compare missing golden -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")
    noev = tmp / "no-events"
    shutil.copytree(golden, noev)
    (noev / "events.jsonl").unlink()
    rc, out, err = _compare("compare_golden.py", golden, noev)
    expect("compare missing events.jsonl -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")

    # capture_m0 missing fixture/lib
    rc, out, err = _run([PY, str(TOOLS / "capture_m0.py"), "--fixture", str(tmp / "no-such.erb"), "--out", str(tmp / "cap"), "--entry", "MAIN"])
    expect("capture_m0 missing fixture -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")

    # capture_real_erbc missing dir / decoy / unknown entry
    rc, out, err = _run([PY, str(TOOLS / "capture_real_erbc.py"), "--entry", "X", "--out", str(tmp / "real-missing"), "--real-erbc", str(tmp / "no-such-erbc")])
    expect("capture_real_erbc missing dir -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")

    # capture_real_turn missing erbc / gen_sql_escape missing committed tsv
    rc, out, err = _run([PY, str(TOOLS / "capture_real_turn.py"), "--case", "no-such-case", "--erbc-dir", str(tmp / "no-such-erbc"), "--golden", str(tmp / "no-such-golden")])
    expect("capture_real_turn missing erbc -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")
    rc, out, err = _run([PY, str(TOOLS / "gen_sql_escape_vectors.py"), "--check", "--out", str(tmp / "no-such-vectors.tsv")])
    expect("gen_sql_escape_vectors missing tsv -> 3 BLOCKED", 3, rc, out, err, "BLOCKED")
    try:
        pointer = load_pointer()
        decoy = str(Path(pointer["default_dir"]) / pointer["decoy"]["dir"])
        if Path(decoy).is_dir():
            rc, out, err = _run([PY, str(TOOLS / "capture_real_erbc.py"), "--entry", "X", "--out", str(tmp / "real-decoy"), "--real-erbc", decoy])
            expect("capture_real_erbc decoy erbc.v1/erbc.v1 -> 3 BLOCKED(size mismatch)", 3, rc, out, err, "BLOCKED")
        else:
            r.add("capture_real_erbc decoy erbc.v1/erbc.v1", BLOCKED, f"decoy dir not present on this host: {decoy}")
    except BlockedError as exc:
        r.add("pointer", BLOCKED, str(exc))

    # pointer present & real dir resolvable?
    try:
        real = verify_real_erbc(real_erbc, check_sha256=False, allow_manifest_drift=allow_manifest_drift)
        r.add("real erbc pointer resolves", PASS, real["dir"])
        if real.get("manifest_drift"):
            for warning in real.get("warnings", []):
                r.add("manifest.txt drift (--allow-manifest-drift)", INFO, warning)
    except BlockedError as exc:
        r.add("real erbc pointer resolves", BLOCKED, str(exc))

    return [r]


# --------------------------------------------------------------------------
# report + main
# --------------------------------------------------------------------------

def run_desktop_turn() -> list[Result]:
    """Verify desktop ScriptPump real-turn goldens (schema kernel-oracle-real-turn/v1)."""
    results: list[Result] = []
    base = GOLDEN / "real-turn"
    dirs = sorted(p for p in base.iterdir() if p.is_dir() and (p / "capture.json").is_file()) if base.is_dir() else []
    desktop_dirs: list[Path] = []
    for d in dirs:
        try:
            schema = json.loads((d / "capture.json").read_text(encoding="utf-8")).get("schema")
        except Exception:  # noqa: BLE001
            schema = None
        if schema == "kernel-oracle-real-turn/v1":
            desktop_dirs.append(d)
    if not desktop_dirs:
        r = Result("desktop-turn", "goldens")
        r.add("desktop real-turn golden", BLOCKED, "no kernel-oracle-real-turn/v1 golden under fixtures/kernel-golden/real-turn/")
        return [r]
    for d in desktop_dirs:
        res = Result("desktop-turn", d.name)
        try:
            rc, out, err = _run(
                [PY, str(TOOLS / "capture_real_turn.py"), "--case", d.name, "--golden", str(d), "--verify"],
                timeout=1200,
            )
        except subprocess.TimeoutExpired:
            res.add("desktop capture == golden", FAIL, "capture_real_turn.py timed out after 1200s")
            results.append(res)
            continue
        if rc == 0:
            res.add("desktop capture == golden", PASS, _tail(out, 5))
        elif rc == EXIT_BLOCKED:
            res.add("desktop capture == golden", BLOCKED, _tail(out + err))
        else:
            res.add("desktop capture == golden", FAIL, f"rc={rc} {_tail(out + err)}")
        results.append(res)
    return results


def _realturn_driver_candidates(cli_value: str | None) -> list[Path]:
    exe = "realturn-driver.exe" if os.name == "nt" else "realturn-driver"
    if cli_value:
        return [Path(cli_value)]
    cands: list[Path] = []
    env = os.environ.get("RUSERA_REALTURN_DRIVER")
    if env:
        cands.append(Path(env))
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    if target_dir:
        cands.append(Path(target_dir) / "release" / exe)
    cands.append(ROOT / "crates" / "target" / "release" / exe)
    cands.append(ROOT / "target" / "release" / exe)
    return cands


def _blocked_summary(actual_dir: Path) -> str:
    path = actual_dir / "blocked.json"
    if not path.is_file():
        return "blocked.json missing"
    try:
        obj = json.loads(path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001
        return f"blocked.json unreadable: {exc}"
    message = str(obj.get("message") or "")
    if len(message) > 260:
        message = message[:260] + "…"
    return (
        f"reason={obj.get('reason')} kind={obj.get('kind')} pc={obj.get('pc')} "
        f"step={obj.get('step')} events={obj.get('events')} executed={obj.get('executed')} "
        f"session_state={obj.get('session_state')} message={message}"
    )


def _collect_realturn_metrics(
    *,
    actual_dir: Path,
    compare_json: Path,
    drv_rc: int,
    compare_rc: int | None,
    drv_out: str,
) -> dict[str, Any]:
    """汇总 real-turn-rust 单 case KPI：compare first_diff/prefix + driver kernel_status。

    数据来源（全部只读，缺失留 None，不编造）：
    - compare.json：first_diff_index/step/line、prefix_matches、golden/actual_records、text_equal；
    - capture.json：driver status + terminal.kind + screens；
    - blocked.json：BLOCKED 时 kind/message/reason/step/events/executed；
    - state.json：capture.json 缺字段时的 status/terminal/screens 回退；
    - driver.stdout.txt：rc=0 路径的 executed=N（driver 仅在 BLOCKED 落 blocked.json.executed）。
    """
    m: dict[str, Any] = {
        "first_diff_index": None,
        "first_diff_step": None,
        "first_diff_line": None,
        "prefix_matches": None,
        "golden_records": None,
        "actual_records": None,
        "text_equal": None,
        "step": None,
        "events": None,
        "executed": None,
        "kernel_status": None,
        "driver_rc": drv_rc,
        "compare_rc": compare_rc,
        # W22-L3：driver capture.json timings.phases（启动分阶段耗时）；缺字段/旧 driver 时为 None。
        "perf": None,
    }
    try:
        if compare_json.is_file():
            cj = json.loads(compare_json.read_text(encoding="utf-8"))
            for key in (
                "first_diff_index",
                "first_diff_step",
                "first_diff_line",
                "prefix_matches",
                "golden_records",
                "actual_records",
                "text_equal",
            ):
                m[key] = cj.get(key)
    except (OSError, ValueError, json.JSONDecodeError):
        pass

    status: str | None = None
    terminal_kind: str | None = None
    screens: int | None = None
    try:
        cap = json.loads((actual_dir / "capture.json").read_text(encoding="utf-8"))
        status = cap.get("status")
        term = cap.get("terminal")
        if isinstance(term, dict):
            terminal_kind = term.get("kind")
        screens = cap.get("screens")
        # W22-L3：读 driver capture.json 的 timings.phases 进 KPI；缺字段/类型不符一律留 None，
        # 不抛错、不影响 first_diff/step 等既有 KPI。
        timings = cap.get("timings")
        if isinstance(timings, dict):
            phases = timings.get("phases")
            phases = phases if isinstance(phases, dict) else {}

            def _perf_num(key: str) -> int | float | None:
                val = phases.get(key)
                return val if isinstance(val, (int, float)) and not isinstance(val, bool) else None

            timings_executed = timings.get("executed")
            m["perf"] = {
                "total_ms": _perf_num("total_ms"),
                "open_ms": _perf_num("open_ms"),
                "keyword_tables_ms": _perf_num("keyword_tables_ms"),
                "session_open_ms": _perf_num("session_open_ms"),
                "executed": timings_executed
                if isinstance(timings_executed, (int, float)) and not isinstance(timings_executed, bool)
                else None,
            }
    except (OSError, ValueError, json.JSONDecodeError):
        pass

    blocked: dict[str, Any] | None = None
    blocked_path = actual_dir / "blocked.json"
    if blocked_path.is_file():
        try:
            blocked = json.loads(blocked_path.read_text(encoding="utf-8"))
        except (OSError, ValueError, json.JSONDecodeError):
            blocked = None

    if screens is None or status is None or terminal_kind is None:
        try:
            st = json.loads((actual_dir / "state.json").read_text(encoding="utf-8"))
            status = status or st.get("status")
            term = st.get("terminal")
            if isinstance(term, dict):
                terminal_kind = terminal_kind or term.get("kind")
            if screens is None:
                screens = len(st.get("screens") or [])
        except (OSError, ValueError, json.JSONDecodeError):
            pass

    executed: int | None = None
    if blocked and blocked.get("executed") is not None:
        executed = blocked.get("executed")
    else:
        mt = re.search(r"executed=(\d+)", drv_out or "")
        if mt:
            executed = int(mt.group(1))

    events = m["actual_records"]
    if events is None and blocked and blocked.get("events") is not None:
        events = blocked.get("events")
    step = screens
    if step is None and blocked and blocked.get("step") is not None:
        step = blocked.get("step")

    if blocked:
        msg = str(blocked.get("message") or "")
        if len(msg) > 160:
            msg = msg[:160] + "…"
        kernel_status = (
            f"BLOCKED kind={blocked.get('kind')} reason={blocked.get('reason')} message={msg}"
        )
    else:
        kernel_status = f"status={status} terminal={terminal_kind}"

    m.update(
        {
            "step": step,
            "events": events,
            "executed": executed,
            "kernel_status": kernel_status,
        }
    )
    return m


def _resolve_real_turn_game(game: str | None, capture: dict[str, Any]) -> Path:
    if game:
        return resolve_game_root(game)
    if os.environ.get("RUSERA_GAMEDIR"):
        return resolve_game_root(None)
    corpus = capture.get("corpus") or {}
    for key in ("source_dir", "dir"):
        raw = corpus.get(key)
        if raw and Path(raw).is_dir():
            return Path(raw).resolve()
    return resolve_game_root(None)


def run_real_turn_rust(
    real_turn_driver: str | None,
    real_erbc: str | None,
    game: str | None,
    scope: str = "both",
    allow_manifest_drift: bool = False,
) -> list[Result]:
    """Run realturn-driver over the desktop real-turn goldens and compare text streams.

    Known state (2026-12-19, CONTRACT-RUST-KERNEL-WAVE2 §22): the real erbc blocks at
    Session::open on CLEARLINE (pc 8578, flat stmt 9358) with 0 events. A driver
    BLOCKED run (exit 2) is reported BLOCKED and never green; compare_real_turn.py
    still runs and its report/evidence is saved under
    tools/kernel-oracle/build/suite/real-turn-rust/<case>/.
    """
    if scope == "kotlin":
        res = Result("real-turn-rust", "scope")
        res.add("realturn-driver rust leg", INFO, "scope=kotlin (Rust leg not verified in this run)")
        return [res]
    base = GOLDEN / "real-turn"
    dirs: list[Path] = []
    # 非 v1 schema 的 golden 目录（如 kernel-oracle-real/v1 的 m0 探针）不参与本腿，
    # 但必须显式上报 INFO，禁止被 schema 过滤静默吞掉（W18-L5 对齐审计）。
    skipped: list[tuple[Path, str | None]] = []
    if base.is_dir():
        for d in sorted(p for p in base.iterdir() if p.is_dir() and (p / "capture.json").is_file()):
            try:
                schema = json.loads((d / "capture.json").read_text(encoding="utf-8")).get("schema")
            except Exception:  # noqa: BLE001
                schema = None
            if schema == "kernel-oracle-real-turn/v1":
                dirs.append(d)
            else:
                skipped.append((d, schema))
    if not dirs:
        res = Result("real-turn-rust", "goldens")
        detail = f"no kernel-oracle-real-turn/v1 golden under {base}"
        if skipped:
            detail += "; skipped non-v1: " + ", ".join(f"{d.name}({schema!r})" for d, schema in skipped)
        res.add("real-turn golden", BLOCKED, detail)
        return [res]
    candidates = _realturn_driver_candidates(real_turn_driver)
    driver = next((p for p in candidates if p.is_file()), None)
    if driver is None:
        res = Result("real-turn-rust", "prerequisites")
        res.add(
            "realturn-driver exe",
            BLOCKED,
            "missing; pass --real-turn-driver/-RealTurnDriver, set RUSERA_REALTURN_DRIVER or "
            "CARGO_TARGET_DIR, or run `cargo build --release -p rusera-realturn --manifest-path "
            f"{ROOT / 'crates' / 'Cargo.toml'}`; tried: "
            + ", ".join(str(p) for p in candidates),
        )
        return [res]
    try:
        erbc_info = verify_real_erbc(real_erbc, allow_manifest_drift=allow_manifest_drift)
    except BlockedError as exc:
        res = Result("real-turn-rust", "prerequisites")
        res.add("real erbc", BLOCKED, str(exc))
        return [res]

    results: list[Result] = []
    for d, schema in skipped:
        skip_res = Result("real-turn-rust", d.name)
        skip_res.add(
            "golden schema",
            INFO,
            f"skipped: schema={schema!r}; real-turn-rust only consumes kernel-oracle-real-turn/v1",
        )
        results.append(skip_res)
    if erbc_info.get("manifest_drift"):
        warn_res = Result("real-turn-rust", "manifest-drift")
        for warning in erbc_info.get("warnings", []):
            warn_res.add("manifest.txt drift (--allow-manifest-drift)", INFO, warning)
            print(f"WARNING: {warning}", file=sys.stderr)
        warn_res.notes.append("three primary artifacts match pointer.json; manifest.txt path/fingerprint text only")
        results.append(warn_res)
    for d in dirs:
        res = Result("real-turn-rust", d.name)
        res.add("golden", PASS, str(d))
        res.add("realturn-driver exe", PASS, str(driver))
        try:
            capture = json.loads((d / "capture.json").read_text(encoding="utf-8"))
        except Exception as exc:  # noqa: BLE001
            res.add("capture.json", FAIL, f"unreadable: {exc}")
            results.append(res)
            continue
        script = TOOLS / "desktop-capture" / "scripts" / f"{d.name}.txt"
        if not script.is_file():
            raw = (capture.get("script") or {}).get("path")
            script = Path(raw) if raw else script
        if not script.is_file():
            res.add("script", BLOCKED, f"script missing: {script}")
            results.append(res)
            continue
        # 脚本在 git 检出时可能被转成 CRLF；driver 的 parse_script 去 \r 并保留中间空行。
        # 所以以 golden capture.json 的 lines 为准，sha 只对换行归一化后的文本比较。
        try:
            script_text = script.read_bytes().decode("utf-8")
        except UnicodeDecodeError as exc:
            res.add("script", FAIL, f"script is not UTF-8: {script}: {exc}")
            results.append(res)
            continue
        if script_text.startswith("\ufeff"):
            script_text = script_text[1:]
        script_lines = [ln[:-1] if ln.endswith("\r") else ln for ln in script_text.split("\n")]
        if script_text.endswith("\n"):
            script_lines.pop()
        if script_text == "":
            script_lines = []
        expected_lines = (capture.get("script") or {}).get("lines")
        expected_sha = str((capture.get("script") or {}).get("sha256") or "")
        normalized_sha = hashlib.sha256(
            script_text.replace("\r\n", "\n").replace("\r", "\n").encode("utf-8")
        ).hexdigest()
        line_ok = expected_lines is None or script_lines == list(expected_lines)
        sha_ok = not expected_sha or normalized_sha == expected_sha
        if not (line_ok and sha_ok):
            res.add(
                "script matches golden",
                FAIL,
                f"script={script} lines_ok={line_ok} normalized_sha256={normalized_sha} golden_sha256={expected_sha}",
            )
            results.append(res)
            continue
        res.add("script", PASS, f"{script} lines={len(script_lines)} normalized_sha256={normalized_sha}")
        try:
            game_root = _resolve_real_turn_game(game, capture)
        except BlockedError as exc:
            res.add("game root", BLOCKED, str(exc))
            results.append(res)
            continue
        case_dir = BUILD / "real-turn-rust" / d.name
        actual_dir = case_dir / "actual-rust"
        if actual_dir.exists():
            shutil.rmtree(actual_dir)
        actual_dir.mkdir(parents=True, exist_ok=True)
        cmd = [
            str(driver),
            "--erbc-dir", str(erbc_info["dir"]),
            "--game-root", str(game_root),
            "--script", str(script),
            "--out", str(actual_dir),
            "--entry", "SYSTEM_TITLE",
        ]
        rand_seed = (capture.get("environment") or {}).get("rand_seed")
        if rand_seed is not None:
            cmd += ["--rand-seed", str(int(rand_seed))]
        started_at = capture.get("started_at_utc")
        if started_at:
            m = re.match(
                r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d+))?(Z|[+-]\d{2}:\d{2})?$",
                str(started_at),
            )
            if m:
                frac = (m.group(2) or "0")[:6].ljust(6, "0")
                tz = m.group(3) or "Z"
                iso = f"{m.group(1)}.{frac}{'+00:00' if tz == 'Z' else tz}"
                clock_ms = int(datetime.fromisoformat(iso).timestamp() * 1000)
                cmd += ["--clock-ms", str(clock_ms)]
        stop_on = capture.get("stop_on")
        if stop_on:
            cmd += ["--stop-on", str(stop_on)]
        try:
            drv_rc, drv_out, drv_err = _run(cmd, timeout=900)
        except subprocess.TimeoutExpired:
            res.add("realturn-driver run", FAIL, "realturn-driver timed out after 900s")
            results.append(res)
            continue
        (case_dir / "driver.stdout.txt").write_text(drv_out, encoding="utf-8")
        (case_dir / "driver.stderr.txt").write_text(drv_err, encoding="utf-8")
        if drv_rc == 0:
            res.add("realturn-driver run", PASS, _tail(drv_err or drv_out, 4))
        elif drv_rc == 2:
            res.add("realturn-driver run", BLOCKED, _blocked_summary(actual_dir))
        else:
            res.add("realturn-driver run", FAIL, f"rc={drv_rc} {_tail(drv_out + drv_err)}")
        artifacts = ("events.jsonl", "state.json", "capture.json")
        missing = [name for name in artifacts if not (actual_dir / name).is_file()]
        if missing:
            res.add("evidence artifacts", BLOCKED if drv_rc == 2 else FAIL, "missing: " + ", ".join(missing))
        else:
            res.add(
                "evidence artifacts",
                PASS,
                f"{actual_dir} ({', '.join(artifacts)}; blocked.json={(actual_dir / 'blocked.json').is_file()})",
            )
        # 终态对齐审计：driver rc=0 只代表进程正常退出；--stop-on 未命中而跑满
        # max-steps 时 terminal.kind=max_steps（rusera-realturn/src/driver.rs:619-624
        # 诚实区分 stop_on / max_steps）。run 腿的 PASS 不得被误读为「已到 stop_on」，
        # 这里显式断言终态；compare 文本流仍是权威差异门。
        if not missing and stop_on:
            try:
                cap_obj = json.loads((actual_dir / "capture.json").read_text(encoding="utf-8"))
                term = cap_obj.get("terminal")
                kind = term.get("kind") if isinstance(term, dict) else None
                if kind == "stop_on":
                    res.add("stop_on terminal", PASS, f"terminal.kind=stop_on stop_on={stop_on!r}")
                elif kind == "max_steps":
                    res.add(
                        "stop_on terminal",
                        FAIL,
                        f"terminal.kind=max_steps: ran to screen cap without hitting stop_on={stop_on!r} "
                        f"(screens={cap_obj.get('screens')}, "
                        f"inputs={cap_obj.get('inputs_scripted_consumed')}/{cap_obj.get('inputs_scripted_total')})",
                    )
                else:
                    res.add(
                        "stop_on terminal",
                        INFO,
                        f"terminal.kind={kind!r} (requested stop_on={stop_on!r}); compare leg remains authoritative",
                    )
            except Exception as exc:  # noqa: BLE001
                res.add("stop_on terminal", BLOCKED if drv_rc == 2 else FAIL, f"unreadable capture.json terminal: {exc}")
        compare_json = case_dir / "compare.json"
        try:
            crc, cout, cerr = _run(
                [
                    PY,
                    str(TOOLS / "compare_real_turn.py"),
                    "--golden", str(d),
                    "--actual", str(actual_dir),
                    "--json-out", str(compare_json),
                ],
                timeout=300,
            )
        except subprocess.TimeoutExpired:
            res.add("compare_real_turn text stream", BLOCKED if drv_rc == 2 else FAIL, "compare_real_turn.py timed out after 300s")
            results.append(res)
            continue
        (case_dir / "compare-stdout.txt").write_text(
            cout + (("\n[stderr]\n" + cerr) if cerr else ""), encoding="utf-8"
        )
        if crc == 0:
            res.add("compare_real_turn text stream", PASS if drv_rc == 0 else INFO, _tail(cout, 3))
        elif crc == 1:
            res.add("compare_real_turn text stream", BLOCKED if drv_rc == 2 else FAIL, _tail(cout, 6))
        elif crc == 2:
            res.add("compare_real_turn text stream", BLOCKED if drv_rc == 2 else FAIL, _tail(cerr + cout, 4))
        else:
            res.add("compare_real_turn text stream", FAIL, f"rc={crc} {_tail(cout + cerr)}")

        # W21-L1 KPI：compare first_diff/prefix + driver kernel_status 进 Result/json/md。
        # 诚实分级：driver blocked(rc=2)=BLOCKED；driver rc=0 但文本不等=FAIL；
        # 只有 rc=0 且 text_equal=true 才 PASS，禁止把文本差异伪装成 PASS。
        metrics = _collect_realturn_metrics(
            actual_dir=actual_dir,
            compare_json=compare_json,
            drv_rc=drv_rc,
            compare_rc=crc,
            drv_out=drv_out,
        )
        res.metrics.update(metrics)
        perf = metrics.get("perf") or {}
        perf_detail = ""
        if perf.get("total_ms") is not None:
            perf_detail = (
                f" perf_total={perf.get('total_ms')}ms"
                f" open={perf.get('open_ms')}ms"
                f" kw={perf.get('keyword_tables_ms')}ms"
                f" sess={perf.get('session_open_ms')}ms"
            )
        kpi_detail = (
            f"first_diff={metrics.get('first_diff_index')} "
            f"prefix={metrics.get('prefix_matches')}/{metrics.get('golden_records')} "
            f"step={metrics.get('step')} events={metrics.get('events')} "
            f"executed={metrics.get('executed')} kernel_status={metrics.get('kernel_status')}"
            + perf_detail
        )
        if drv_rc == 2:
            res.add("real-turn-rust KPI", BLOCKED, kpi_detail)
        elif drv_rc == 0 and metrics.get("text_equal") is True:
            res.add("real-turn-rust KPI", PASS, kpi_detail)
        elif drv_rc == 0:
            res.add(
                "real-turn-rust KPI",
                FAIL,
                kpi_detail + " (driver rc=0 但文本流不等或 compare 报告缺失，不得判 PASS)",
            )
        else:
            res.add("real-turn-rust KPI", FAIL, kpi_detail + f" (driver rc={drv_rc})")

        if (actual_dir / "blocked.json").is_file():
            res.notes.append(f"evidence: {actual_dir}; compare: {compare_json}")
        results.append(res)
    return results


def run_gen_sql_escape() -> list[Result]:
    """Regenerate SQL_ESCAPE pure vectors from the live registry and diff committed tsv."""
    res = Result("builtins-sql-escape", "sql_escape_vectors")
    try:
        rc, out, err = _run([PY, "-X", "utf8", str(TOOLS / "gen_sql_escape_vectors.py"), "--check"], timeout=600)
    except subprocess.TimeoutExpired:
        res.add("sql_escape_vectors.tsv == live generator", FAIL, "gen_sql_escape_vectors.py timed out after 600s")
        return [res]
    if rc == 0:
        res.add("sql_escape_vectors.tsv == live generator", PASS, _tail(out))
    elif rc == EXIT_BLOCKED:
        res.add("sql_escape_vectors.tsv == live generator", BLOCKED, _tail(out + err))
    else:
        res.add("sql_escape_vectors.tsv == live generator", FAIL, f"rc={rc} {_tail(out + err)}")
    return [res]


def _find_cargo() -> str | None:
    exe = shutil.which("cargo") or shutil.which("cargo.exe")
    if exe:
        return exe
    candidate = Path.home() / ".cargo" / "bin" / ("cargo.exe" if os.name == "nt" else "cargo")
    return str(candidate) if candidate.is_file() else None


def run_gen_dt(dt_runner: str | None) -> list[Result]:
    """DataTable value-arg oracle: Kotlin generator round-trip + Rust replay comparison."""
    results: list[Result] = []
    kt = Result("builtins-dt", "dt_vectors_kotlin")
    try:
        rc, out, err = _run(
            [PY, "-X", "utf8", str(TOOLS / "gen_dt_vectors.py"), "--check"], timeout=1200
        )
    except subprocess.TimeoutExpired:
        kt.add("dt_*.tsv == live Kotlin generator", FAIL, "gen_dt_vectors.py timed out after 1200s")
    else:
        if rc == 0:
            kt.add("dt_*.tsv == live Kotlin generator", PASS, _tail(out))
        elif rc == 3:
            kt.add("dt_*.tsv == live Kotlin generator", BLOCKED, _tail(out + err))
        else:
            kt.add("dt_*.tsv == live Kotlin generator", FAIL, f"rc={rc} {_tail(out + err)}")
    results.append(kt)

    rs = Result("builtins-dt", "dt_vectors_rust")
    vec_dir = TOOLS / "vectors" / "builtins"
    runner = dt_runner or os.environ.get("RUSERA_DT_RUNNER") or None
    if runner:
        cmd = [str(Path(runner)), str(vec_dir)]
        env = None
    else:
        cargo = _find_cargo()
        if not cargo:
            rs.add(
                "Rust dt-vectors vs Kotlin vectors",
                BLOCKED,
                "cargo not found; pass --dt-runner / set RUSERA_DT_RUNNER or install rustup",
            )
            results.append(rs)
            return results
        env = os.environ.copy()
        env.setdefault("CARGO_TARGET_DIR", str(TOOLS / "build" / "dt-runner-target"))
        cmd = [
            cargo,
            "run",
            "--quiet",
            "--manifest-path",
            str(TOOLS / "dt-runner" / "Cargo.toml"),
            "--",
            str(vec_dir),
        ]
    try:
        rc, out, err = _run(cmd, timeout=1800, env=env)
    except subprocess.TimeoutExpired:
        rs.add("Rust dt-vectors vs Kotlin vectors", FAIL, "dt-vectors timed out after 1800s")
        results.append(rs)
        return results
    summary = [ln for ln in out.splitlines() if ln.startswith("[dt-vectors] total")]
    fails = [ln for ln in out.splitlines() if ln.startswith("FAIL ")]
    detail = (summary[0] if summary else _tail(out)) + (
        " || " + " || ".join(fails[:3]) if fails else ""
    )
    if rc == 0:
        rs.add("Rust dt-vectors vs Kotlin vectors", PASS, detail[:900])
    elif rc == 1:
        rs.add("Rust dt-vectors vs Kotlin vectors", FAIL, detail[:1400])
    elif rc == 3:
        rs.add("Rust dt-vectors vs Kotlin vectors", BLOCKED, detail[:600] + " " + _tail(err, 2))
    else:
        rs.add(
            "Rust dt-vectors vs Kotlin vectors",
            FAIL,
            f"rc={rc} {(_tail(out + ' ' + err))[:900]}",
        )
    results.append(rs)
    return results


def run_gen_errors(error_runner: str | None, error_lib_dir: str | None = None) -> list[Result]:
    """Error-family oracle: Kotlin generator round-trip + Rust error-text table leg."""
    results: list[Result] = []
    kt = Result("errors", "error_vectors_kotlin")
    cmd = [PY, "-X", "utf8", str(TOOLS / "gen_error_vectors.py"), "--check"]
    if error_lib_dir:
        cmd += ["--lib-dir", error_lib_dir]
    try:
        rc, out, err = _run(cmd, timeout=1200)
    except subprocess.TimeoutExpired:
        kt.add("error/*.json == live Kotlin generator", FAIL, "gen_error_vectors.py timed out after 1200s")
    else:
        if rc == 0:
            kt.add("error/*.json == live Kotlin generator", PASS, _tail(out))
        elif rc == 3:
            kt.add("error/*.json == live Kotlin generator", BLOCKED, _tail(out + err))
        else:
            kt.add("error/*.json == live Kotlin generator", FAIL, f"rc={rc} {_tail(out + err)}")
    results.append(kt)

    rs = Result("errors", "error_vectors_rust")
    manifest = FIXTURES / "kernel-vectors" / "errors" / "manifest.tsv"
    runner = error_runner or os.environ.get("RUSERA_ERROR_RUNNER") or None
    if runner:
        cmd = [str(Path(runner)), str(manifest)]
        env = None
    else:
        cargo = _find_cargo()
        if not cargo:
            rs.add(
                "Rust error table vs Kotlin error vectors",
                BLOCKED,
                "cargo not found; pass --error-runner / set RUSERA_ERROR_RUNNER or install rustup",
            )
            results.append(rs)
            return results
        env = os.environ.copy()
        env.setdefault("CARGO_TARGET_DIR", str(TOOLS / "build" / "error-runner-target"))
        cmd = [
            cargo,
            "run",
            "--quiet",
            "--manifest-path",
            str(TOOLS / "error-runner" / "Cargo.toml"),
            "--",
            str(manifest),
        ]
    try:
        rc, out, err = _run(cmd, timeout=600, env=env)
    except subprocess.TimeoutExpired:
        rs.add("Rust error table vs Kotlin error vectors", FAIL, "error-vectors timed out after 600s")
        results.append(rs)
        return results
    summary = [ln for ln in out.splitlines() if ln.startswith("[error-vectors] total")]
    fails = [ln for ln in out.splitlines() if " FAIL " in ln]
    detail = (summary[-1] if summary else _tail(out)) + (
        " || " + " || ".join(fails[:3]) if fails else ""
    )
    if rc == 0:
        rs.add("Rust error table vs Kotlin error vectors", PASS, detail[:900])
    elif rc == 1:
        rs.add("Rust error table vs Kotlin error vectors", FAIL, detail[:1400])
    elif rc == 3:
        rs.add("Rust error table vs Kotlin error vectors", BLOCKED, detail[:600] + " " + _tail(err, 2))
    else:
        rs.add(
            "Rust error table vs Kotlin error vectors",
            FAIL,
            f"rc={rc} {_tail(out + ' ' + err)[:900]}",
        )
    results.append(rs)
    return results


def render_report(all_results: list[Result], started: str, suites: list[str], scope: str) -> str:
    lines = [
        "# Oracle suite report",
        "",
        f"- started: {started}",
        f"- suites: {', '.join(suites)}",
        f"- scope: {scope}",
        f"- kernel-oracle tool dir: {TOOLS}",
        "",
        "| suite | case | status | checks |",
        "|---|---|---|---|",
    ]
    for res in all_results:
        checks = "<br>".join(f"{c}: **{s}**" + (f" — {d}" if d else "") for c, s, d in res.checks)
        lines.append(f"| {res.suite} | {res.name} | **{res.status}** | {checks.replace('|', '/')} |")
    lines.append("")
    # Per-suite roster: one row per suite with PASS/FAIL/BLOCKED counts.
    roster: dict[str, dict[str, int]] = {}
    for res in all_results:
        slot = roster.setdefault(res.suite, {PASS: 0, FAIL: 0, BLOCKED: 0})
        slot[res.status] = slot.get(res.status, 0) + 1
    lines += ["## Suite status", "", "| suite | status | PASS | FAIL | BLOCKED |", "|---|---|---:|---:|---:|"]
    for sname in suites:
        c = roster.get(sname, {PASS: 0, FAIL: 0, BLOCKED: 0})
        st = FAIL if c.get(FAIL, 0) else (BLOCKED if c.get(BLOCKED, 0) else PASS)
        lines.append(f"| {sname} | **{st}** | {c.get(PASS, 0)} | {c.get(FAIL, 0)} | {c.get(BLOCKED, 0)} |")
    lines.append("")
    # W21-L1：real-turn-rust KPI 汇总（每 case 一行：first_diff/prefix/step/events/executed/kernel_status）。
    rt_results = [r for r in all_results if r.suite == "real-turn-rust" and r.metrics]
    if rt_results:
        lines += [
            "## real-turn-rust KPI",
            "",
            "| case | first_diff | prefix | step | events | executed | perf_ms(total/open/kw/sess) | kernel_status |",
            "|---|---:|---:|---:|---:|---:|---|---|",
        ]
        for r in rt_results:
            m = r.metrics
            fd = m.get("first_diff_index")
            fd_s = "-1" if fd is None else str(fd)
            prefix = f"{m.get('prefix_matches')}/{m.get('golden_records')}"
            ks = str(m.get("kernel_status") or "").replace("|", "/").replace("\n", " ")
            perf = m.get("perf") or {}
            if perf.get("total_ms") is not None:
                perf_cell = (
                    f"{perf.get('total_ms')}/{perf.get('open_ms')}/"
                    f"{perf.get('keyword_tables_ms')}/{perf.get('session_open_ms')}"
                )
            else:
                perf_cell = "-"
            lines.append(
                f"| {r.name} | {fd_s} | {prefix} | {m.get('step')} | "
                f"{m.get('events')} | {m.get('executed')} | {perf_cell} | {ks} |"
            )
        lines.append("")
        lines.append(
            "> perf_ms 取自 driver capture.json `timings.phases`（total/open/keyword_tables/session_open）；"
            "旧 driver 或缺字段显示 `-`，不影响 first_diff/step 判定。"
        )
        lines.append("")
    # Real red items (FAIL / BLOCKED), never hidden.
    reds = [r for r in all_results if r.status in (FAIL, BLOCKED)]
    lines += ["## 红项清单（FAIL / BLOCKED）", ""]
    if not reds:
        lines.append("- （无）")
    for r in reds:
        bad = [f"{c}: {d}" for c, s, d in r.checks if s in (FAIL, BLOCKED)]
        lines.append(f"- **{r.status}** `{r.suite}/{r.name}` — " + " | ".join(bad)[:700])
    lines.append("")
    counts = {PASS: 0, FAIL: 0, BLOCKED: 0}
    for res in all_results:
        if res.status in counts:
            counts[res.status] += 1
    lines.append(f"Summary: PASS={counts[PASS]} FAIL={counts[FAIL]} BLOCKED={counts[BLOCKED]} total={len(all_results)}")
    return "\n".join(lines) + "\n"


def run_gen_mod(mod_runner: str | None) -> list[Result]:
    """M5b/K8b WASM-only mod runtime golden vectors: replay manifest through mod-vectors."""
    rs = Result("mod", "mod_vectors_rust")
    manifest = FIXTURES / "kernel-vectors" / "mod" / "manifest.tsv"
    wasm_dir = manifest.parent / "wasm"
    if not manifest.is_file():
        rs.add("Rust mod-vectors vs mod golden vectors", BLOCKED, f"manifest missing: {manifest}")
        return [rs]
    if not wasm_dir.is_dir():
        rs.add("Rust mod-vectors vs mod golden vectors", BLOCKED, f"wasm fixture dir missing: {wasm_dir}")
        return [rs]
    runner = mod_runner or os.environ.get("RUSERA_MOD_RUNNER") or None
    if runner:
        cmd = [str(Path(runner)), str(manifest), "--wasm-dir", str(wasm_dir)]
        env = None
    else:
        cargo = _find_cargo()
        if not cargo:
            rs.add(
                "Rust mod-vectors vs mod golden vectors",
                BLOCKED,
                "cargo not found; pass --mod-runner / set RUSERA_MOD_RUNNER or install rustup",
            )
            return [rs]
        env = os.environ.copy()
        env.setdefault("CARGO_TARGET_DIR", str(TOOLS / "build" / "mod-runner-target"))
        cmd = [
            cargo,
            "run",
            "--quiet",
            "--offline",
            "--manifest-path",
            str(TOOLS / "mod-runner" / "Cargo.toml"),
            "--",
            str(manifest),
            "--wasm-dir",
            str(wasm_dir),
        ]
    try:
        rc, out, err = _run(cmd, timeout=900, env=env)
    except subprocess.TimeoutExpired:
        rs.add("Rust mod-vectors vs mod golden vectors", FAIL, "mod-vectors timed out after 900s")
        return [rs]
    except (FileNotFoundError, OSError) as exc:
        rs.add("Rust mod-vectors vs mod golden vectors", BLOCKED, f"mod-vectors runner unavailable: {exc}")
        return [rs]
    summary = [ln for ln in out.splitlines() if ln.startswith("[mod-vectors] total")]
    fails = [ln for ln in out.splitlines() if ln.startswith("FAIL ")]
    detail = (summary[-1] if summary else _tail(out)) + (
        " || " + " || ".join(fails[:3]) if fails else ""
    )
    if rc == 0:
        rs.add("Rust mod-vectors vs mod golden vectors", PASS, detail[:900])
    elif rc == 1:
        rs.add("Rust mod-vectors vs mod golden vectors", FAIL, detail[:1400])
    elif rc == 3:
        rs.add(
            "Rust mod-vectors vs mod golden vectors",
            BLOCKED,
            detail[:600] + " " + _tail(err, 2),
        )
    else:
        rs.add(
            "Rust mod-vectors vs mod golden vectors",
            FAIL,
            f"rc={rc} {_tail(out + ' ' + err)[:900]}",
        )
    return [rs]


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    all_suites = [
        "real-erbc",
        "real-turn",
        "desktop-turn",
        "real-turn-rust",
        "builtins-sql-escape",
        "builtins-dt",
        "errors",
        "mod",
        "opcode-matrix",
        "blocked-semantics",
    ]
    ap.add_argument("--suite", default="", help="comma separated suites or 'all': " + ",".join(all_suites))
    ap.add_argument("--all", action="store_true", help="all suites")
    ap.add_argument("--real-erbc", default=None)
    ap.add_argument(
        "--allow-manifest-drift",
        action="store_true",
        help="allow manifest.txt bytes/sha drift vs pointer.json when program.erbc/program.meta/"
        "program.stmt.idx match exactly; manifest.txt only records rebuild path/fingerprint text. "
        "Never modifies fixtures/pointer.json; warning is printed and recorded in the report.",
    )
    ap.add_argument("--game", default=None)
    ap.add_argument("--rust-driver", default=None, help="path to Rust m0_real_driver (real-erbc leg)")
    ap.add_argument(
        "--real-turn-driver",
        default=None,
        help="path to Rust realturn-driver exe (real-turn-rust leg); default: RUSERA_REALTURN_DRIVER / $CARGO_TARGET_DIR/release / workspace-android/crates/target/release",
    )
    ap.add_argument("--scope", choices=["both", "kotlin"], default="both")
    ap.add_argument(
        "--dt-runner",
        default=None,
        help="prebuilt dt-vectors exe; default: RUSERA_DT_RUNNER or cargo run on tools/kernel-oracle/dt-runner",
    )
    ap.add_argument(
        "--error-runner",
        default=None,
        help="prebuilt error-vectors exe; default: RUSERA_ERROR_RUNNER or cargo run on tools/kernel-oracle/error-runner",
    )
    ap.add_argument(
        "--mod-runner",
        default=None,
        help="prebuilt mod-vectors exe; default: RUSERA_MOD_RUNNER or cargo run on tools/kernel-oracle/mod-runner",
    )
    ap.add_argument(
        "--error-lib-dir",
        default=None,
        help="jars dir for gen_error_vectors.py (core-vm-jvm-*.jar); default: RUSERA_KERNEL_LIBS or probe",
    )
    ap.add_argument("--update-golden", action="store_true")
    ap.add_argument("--report", type=Path, default=TOOLS / "build" / "suite-report.md")
    ap.add_argument("--json-out", type=Path, default=TOOLS / "build" / "suite-report.json")
    args = ap.parse_args(argv)

    suites = [s.strip() for s in args.suite.split(",") if s.strip()]
    if "all" in suites:
        suites = list(all_suites)
    if args.all:
        suites = all_suites
    if not suites:
        suites = ["opcode-matrix", "blocked-semantics"]
    unknown = [s for s in suites if s not in all_suites]
    if unknown:
        print(f"unknown suite(s): {unknown}", file=sys.stderr)
        return EXIT_USAGE
    BUILD.mkdir(parents=True, exist_ok=True)
    started = datetime.now().strftime("%Y-%m-%d %H:%M:%S")
    all_results: list[Result] = []
    for s in suites:
        if s == "real-erbc":
            all_results += run_capture_suite(s, FIXTURES / "kernel-m0" / "real-erbc" / "cases.json", args.real_erbc, args.game, args.update_golden, args.rust_driver, args.scope, args.allow_manifest_drift)
        elif s == "real-turn":
            all_results += run_capture_suite(s, FIXTURES / "kernel-m0" / "real-turn" / "cases.json", args.real_erbc, args.game, args.update_golden, args.rust_driver, args.scope, args.allow_manifest_drift)
        elif s == "desktop-turn":
            all_results += run_desktop_turn()
        elif s == "real-turn-rust":
            all_results += run_real_turn_rust(args.real_turn_driver, args.real_erbc, args.game, args.scope, args.allow_manifest_drift)
        elif s == "builtins-sql-escape":
            all_results += run_gen_sql_escape()
        elif s == "builtins-dt":
            all_results += run_gen_dt(args.dt_runner)
        elif s == "errors":
            all_results += run_gen_errors(args.error_runner, args.error_lib_dir)
        elif s == "mod":
            all_results += run_gen_mod(args.mod_runner)
        elif s == "opcode-matrix":
            all_results += run_opcode_matrix()
        elif s == "blocked-semantics":
            all_results += run_blocked_semantics(args.real_erbc, args.allow_manifest_drift)

    report = render_report(all_results, started, suites, args.scope)
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(report, encoding="utf-8")
    args.json_out.parent.mkdir(parents=True, exist_ok=True)
    args.json_out.write_text(json.dumps({"started": started, "suites": suites, "scope": args.scope, "results": [r.as_dict() for r in all_results]}, ensure_ascii=False, indent=2), encoding="utf-8")
    print(report)
    print(f"report: {args.report} json: {args.json_out}")

    statuses = [r.status for r in all_results]
    if FAIL in statuses:
        return EXIT_FAIL
    if BLOCKED in statuses:
        return EXIT_BLOCKED
    return EXIT_OK


if __name__ == "__main__":
    try:
        sys.exit(main())
    except BlockedError as exc:
        sys.exit(report_blocked(exc))
