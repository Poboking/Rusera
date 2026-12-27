#!/usr/bin/env python3
"""Capture a real-erbc golden (events.jsonl + state.json + capture.json) via vmdbg.

Launcher around the new `vmdbg kernel-oracle-real` subcommand
(tools/vmdbg/.../CmdKernelOracleReal.kt).  It runs the Kotlin reference assembly
(Assembler.assemble -> GameSession over the real program.erbc four-piece) and
writes line-granularity console events + return state.

Required artifacts are verified through oracle_paths (missing/mismatch => BLOCKED,
exit 3).  The real erbc was compiled by an older compiler digest, so vmdbg's
freshness gate is bypassed explicitly with `--no-digest-check` (vmdbg prints a WARN
to stderr); pass --strict-digest to keep the gate enabled.

Usage:
  python tools/kernel-oracle/capture_real_erbc.py \
      --entry COM201 --out fixtures/kernel-golden/m0-real-erbc/com201_ret0

Exit codes: 0 capture written; 3 BLOCKED (artifact missing/mismatch) or
post-run output missing; otherwise the vmdbg JVM exit code (1 usage/assembly,
2 entry not found, 3 runtime error with error.json in --out).
"""
from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from oracle_paths import (  # noqa: E402
    BlockedError,
    EXIT_BLOCKED,
    find_java,
    report_blocked,
    require_vmdbg_lib,
    resolve_game_root,
    verify_real_erbc,
)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--entry", required=True, help="real erbc function key (uppercased)")
    ap.add_argument("--out", required=True, type=Path, help="output directory")
    ap.add_argument("--real-erbc", default=None, help="override real erbc dir (else env/pointer)")
    ap.add_argument("--game", default=None, help="override game root (else env RUSERA_GAMEDIR/default)")
    ap.add_argument("--pre", default=None, help="; separated pre-call function keys (vmdbg call syntax)")
    ap.add_argument("--sets", default=None, help="; separated NAME[i]=V pre-state injections")
    ap.add_argument("--addchara", default=None, help="comma separated character numbers")
    ap.add_argument("--inputs", default=None, help="comma separated scripted input values")
    ap.add_argument("--args", default=None, help="comma separated int/str arguments")
    ap.add_argument("--columns", type=int, default=4096, help="console width (default 4096 to avoid wrapping)")
    ap.add_argument("--steps", type=int, default=10_000_000, help="max executed steps")
    ap.add_argument("--xmx", default="6g", help="JVM -Xmx (default 6g; real program.erbc needs headroom)")
    ap.add_argument("--timeout", type=float, default=1800.0, help="subprocess timeout seconds")
    ap.add_argument("--strict-digest", action="store_true", help="do not pass --no-digest-check")
    ap.add_argument("--no-verify-sha256", action="store_true", help="skip sha256 verification (size still checked)")
    args = ap.parse_args(argv)

    try:
        real = verify_real_erbc(args.real_erbc, check_sha256=not args.no_verify_sha256)
        game = resolve_game_root(args.game)
        lib = require_vmdbg_lib()
    except BlockedError as exc:
        return report_blocked(exc)

    out_dir: Path = args.out.resolve()
    if out_dir.exists():
        # Remove stale golden/error artifacts so a failed run cannot be mistaken for success.
        for name in ("events.jsonl", "state.json", "capture.json", "error.json"):
            p = out_dir / name
            if p.is_file():
                p.unlink()
    out_dir.mkdir(parents=True, exist_ok=True)
    work = Path(__file__).resolve().parent / "build" / "vmdbg-work" / out_dir.name
    work.mkdir(parents=True, exist_ok=True)

    cmd: list[str] = [
        find_java(),
        f"-Xmx{args.xmx}",
        "-Dfile.encoding=UTF-8",
        "-cp",
        str(lib / "*"),
        "com.rusera.port.vmdbg.MainKt",
        "--erbc",
        real["dir"],
        "--game",
        str(game),
        "--work",
        str(work),
        "--columns",
        str(args.columns),
        "--steps",
        str(args.steps),
    ]
    if not args.strict_digest:
        cmd.append("--no-digest-check")
    cmd += ["kernel-oracle-real", "--out", str(out_dir), "--entry", args.entry.upper()]
    if args.pre:
        cmd += ["--pre", args.pre]
    if args.sets:
        cmd += ["--sets", args.sets]
    if args.addchara:
        cmd += ["--addchara", args.addchara]
    if args.inputs:
        cmd += ["--inputs", args.inputs]
    if args.args:
        cmd += ["--args", args.args]

    try:
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=args.timeout, encoding="utf-8", errors="replace")
    except subprocess.TimeoutExpired as exc:
        print(f"capture_real_erbc: timed out after {exc.timeout}s", file=sys.stderr)
        return 124  # timeout is an incomplete observation, not a diff and not a typed BLOCKED
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    if proc.returncode != 0:
        print(f"capture_real_erbc: vmdbg kernel-oracle-real failed with exit {proc.returncode}", file=sys.stderr)
        return proc.returncode

    events = out_dir / "events.jsonl"
    state = out_dir / "state.json"
    capture = out_dir / "capture.json"
    for p in (events, state):
        if not p.is_file():
            print(f"BLOCKED: capture exited 0 but did not write {p}", file=sys.stderr)
            return EXIT_BLOCKED
    print(f"capture_real_erbc: OK out={out_dir} events_bytes={events.stat().st_size} state_bytes={state.stat().st_size} capture={capture.is_file()}")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except BlockedError as exc:
        sys.exit(report_blocked(exc))
    except Exception as exc:  # pragma: no cover
        print(f"capture_real_erbc: unexpected error: {exc}", file=sys.stderr)
        sys.exit(2)
