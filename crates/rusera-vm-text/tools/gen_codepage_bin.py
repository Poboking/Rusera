#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Build rusera-vm-text/data/codepage_encode.bin from the JDK17 oracle TSV.

Binary layout (little-endian):
    magic  b"ECP1"
    units  u32 = 0x10000
    cp936  [u16; 65536]   (0 = unmappable; otherwise two-byte CP936 big-endian code)
    cp949  [u16; 65536]
    cp950  [u16; 65536]

The runtime reads mapped values directly by UTF-16 unit index; no text table is
parsed at startup.

Usage:
    python crates/rusera-vm-text/tools/gen_codepage_bin.py [--check]
"""

from __future__ import annotations

import argparse
import struct
import sys
from pathlib import Path

CRATE = Path(__file__).resolve().parents[1]
TSV = CRATE / "data" / "codepage_encode.tsv"
BIN = CRATE / "data" / "codepage_encode.bin"
UNITS = 0x1_0000
TABLE_BYTES = UNITS * 2


def build() -> bytes:
    tables = [[0] * UNITS for _ in range(3)]
    rows = 0
    for lineno, line in enumerate(TSV.read_text(encoding="utf-8").splitlines(), 1):
        if not line or line.startswith("#"):
            continue
        cols = line.split("\t")
        if len(cols) != 4:
            raise SystemExit(f"bad column count at {lineno}: {line!r}")
        unit = int(cols[0], 16)
        if unit != rows:
            raise SystemExit(f"unit order mismatch at {lineno}: {unit:04x} != {rows:04x}")
        if rows >= UNITS:
            raise SystemExit(f"too many rows at {lineno}")
        for k in range(3):
            raw = cols[k + 1]
            if rows < 0x80:
                if raw != f"{rows:02x}":
                    raise SystemExit(f"ASCII non-identity at {lineno} cp{k}: {raw!r}")
                continue
            if raw == "3f":
                continue
            if len(raw) != 4:
                raise SystemExit(f"bad mapped hex at {lineno} cp{k}: {raw!r}")
            tables[k][rows] = int(raw, 16)
        rows += 1
    if rows != UNITS:
        raise SystemExit(f"expected {UNITS} rows, got {rows}")
    payload = b"ECP1" + struct.pack("<I", UNITS)
    for table in tables:
        payload += struct.pack(f"<{UNITS}H", *table)
    assert len(payload) == 8 + 3 * TABLE_BYTES
    return payload


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    payload = build()
    if args.check:
        current = BIN.read_bytes() if BIN.is_file() else None
        if current != payload:
            print(f"codepage binary drift: disk={None if current is None else len(current)} expected={len(payload)}")
            return 1
        print(f"codepage binary: --check OK bytes={len(payload)}")
        return 0
    BIN.write_bytes(payload)
    print(f"codepage binary: wrote {BIN} bytes={len(payload)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
