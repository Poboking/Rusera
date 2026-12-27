#!/usr/bin/env python3
"""Create an isolated, writable game root for kernel-oracle real-turn captures.

The real corpus root is read-only by policy. GameSession's default save wiring
(FileSystemOps + RootedSaveFileIo) writes save1..20.sav / global.sav under
`<gameRoot>/sav` and `<gameRoot>/dat`; so we mirror every read-only subtree with
NTFS directory junctions and copy top-level files, leaving `sav/` and `dat/`
as fresh local directories.

Usage:
  python make_isolated_game_root.py --source <corpus-root> --target <work-dir>/game-root
"""
from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
from pathlib import Path

READONLY_EXCLUDE = {"sav", "dat"}


def _safe_remove_target(dst: Path) -> None:
    """Remove a previously created isolated root without following junctions.

    Windows junctions are removed with os.rmdir on the link itself; the canonical
    corpus they point at is never traversed or modified.
    """
    if not dst.exists():
        return
    for child in dst.iterdir():
        if child.is_junction() or child.is_symlink():
            os.rmdir(child)  # removes the reparse point only
        elif child.is_dir():
            shutil.rmtree(child)
        else:
            child.unlink()
    dst.rmdir()


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--source", required=True)
    ap.add_argument("--target", required=True)
    ap.add_argument("--force", action="store_true", help="recreate target if it exists")
    a = ap.parse_args(argv)
    src = Path(a.source).resolve()
    dst = Path(a.target).resolve()
    if not src.is_dir():
        print(f"source corpus root missing: {src}", file=sys.stderr)
        return 3
    if dst == src:
        print("target equals source; refusing", file=sys.stderr)
        return 2
    if dst.exists():
        if not a.force:
            print(f"target already exists: {dst} (use --force)", file=sys.stderr)
            return 2
        _safe_remove_target(dst)
    dst.mkdir(parents=True, exist_ok=True)
    for entry in sorted(src.iterdir(), key=lambda p: p.name.lower()):
        if entry.name in READONLY_EXCLUDE:
            continue
        out = dst / entry.name
        if entry.is_dir() and not entry.is_symlink():
            rc = subprocess.run(
                ["cmd", "/c", "mklink", "/J", str(out), str(entry)],
                capture_output=True, text=True, encoding="mbcs", errors="replace",
            )
            if rc.returncode != 0:
                print(f"junction failed for {entry}: {rc.stdout}"); print(rc.stderr, file=sys.stderr)
                return 3
        elif entry.is_file():
            shutil.copy2(entry, out)
    for d in ("sav", "dat"):
        (dst / d).mkdir(exist_ok=True)
    print(f"isolated game root ready: {dst} (source={src})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
