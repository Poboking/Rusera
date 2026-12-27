#!/usr/bin/env python3
"""W16-L2：在真实 erbc 上跑 `realturn-driver --collect-gaps` 并打印清单路径。

用法：
  python tools/kernel-oracle/collect_gaps.py [--erbc-dir DIR] [--out DIR] [--driver EXE]

erbc 解析顺序：--erbc-dir > $RUSERA_REAL_ERBC_DIR > fixtures/kernel-m0/real-erbc/pointer.json
的 default_dir。只校验四件套存在（不做 size/sha 闸，fixcore 构建产物可直接用）。

driver 查找顺序：--driver > $RUSERA_REALTURN_DRIVER > $CARGO_TARGET_DIR/release/realturn-driver[.exe]
> workspace-android/crates/target/release/realturn-driver[.exe]。

产出：<out>/collect-gaps.json（schema kernel-oracle-real-turn-gaps/v1，有序 blocker 清单）
与 collect-gaps.txt（人类可读全量清单）。采集成功退出 0；缺 driver/erbc 或打开失败退 3/2。
"""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
from datetime import datetime
from pathlib import Path

TOOLS = Path(__file__).resolve().parent
RUSERA_ANDROID = TOOLS.parent
BUILD = TOOLS / "build" / "collect-gaps"
ARTIFACTS = ("program.erbc", "program.meta", "program.stmt.idx")


def resolve_erbc(cli_value: str | None) -> Path | None:
    if cli_value:
        return Path(cli_value).expanduser().resolve()
    env = os.environ.get("RUSERA_REAL_ERBC_DIR")
    if env:
        return Path(env).expanduser().resolve()
    pointer = RUSERA_ANDROID / "fixtures" / "kernel-m0" / "real-erbc" / "pointer.json"
    if pointer.is_file():
        try:
            import json

            obj = json.loads(pointer.read_text(encoding="utf-8"))
            default = obj.get("default_dir")
            if default:
                return Path(default).expanduser().resolve()
        except Exception:  # noqa: BLE001
            pass
    return None


def find_driver(cli_value: str | None) -> Path | None:
    exe = "realturn-driver.exe" if os.name == "nt" else "realturn-driver"
    if cli_value:
        return Path(cli_value).expanduser().resolve()
    env = os.environ.get("RUSERA_REALTURN_DRIVER")
    if env:
        return Path(env).expanduser().resolve()
    target_dir = os.environ.get("CARGO_TARGET_DIR")
    candidates: list[Path] = []
    if target_dir:
        candidates.append(Path(target_dir) / "release" / exe)
    candidates.append(RUSERA_ANDROID / "crates" / "target" / "release" / exe)
    candidates.append(RUSERA_ANDROID / "target" / "release" / exe)
    return next((p for p in candidates if p.is_file()), None)


def main() -> int:
    ap = argparse.ArgumentParser(description="W16-L2 realturn-driver --collect-gaps wrapper")
    ap.add_argument("--erbc-dir", "--real-erbc", dest="erbc_dir", default=None)
    ap.add_argument("--out", default=None, help="输出目录（默认 tools/kernel-oracle/build/collect-gaps/<timestamp>）")
    ap.add_argument("--driver", default=None, help="realturn-driver 可执行文件路径")
    args = ap.parse_args()

    erbc = resolve_erbc(args.erbc_dir)
    if erbc is None or not erbc.is_dir() or not all((erbc / name).is_file() for name in ARTIFACTS):
        print(
            f"BLOCKED: real erbc four-piece missing under {erbc} "
            f"(pass --erbc-dir / set RUSERA_REAL_ERBC_DIR)",
            file=sys.stderr,
        )
        return 3

    driver = find_driver(args.driver)
    if driver is None:
        print(
            "BLOCKED: realturn-driver not found; build with "
            "`cargo build --release --offline -p rusera-realturn` "
            "or pass --driver / set RUSERA_REALTURN_DRIVER",
            file=sys.stderr,
        )
        return 3

    out = Path(args.out).expanduser().resolve() if args.out else BUILD / datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True, exist_ok=True)

    cmd = [str(driver), "--collect-gaps", "--erbc-dir", str(erbc), "--out", str(out)]
    print(f"$ {' '.join(cmd)}")
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)

    manifest = out / "collect-gaps.json"
    if proc.returncode == 0 and manifest.is_file():
        print(f"COLLECT-GAPS MANIFEST: {manifest}")
        print(f"COLLECT-GAPS TEXT:    {out / 'collect-gaps.txt'}")
        return 0
    print(
        f"COLLECT-GAPS FAILED rc={proc.returncode} manifest_present={manifest.is_file()}",
        file=sys.stderr,
    )
    return proc.returncode if proc.returncode in (0, 2) else 1


if __name__ == "__main__":
    raise SystemExit(main())
