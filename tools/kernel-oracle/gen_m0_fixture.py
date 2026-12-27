#!/usr/bin/env python3
"""Generate the M0 ERB fixtures for the Rust-kernel oracle.

Writes fixtures/kernel-m0/m0_flow.erb (small, single block) and
fixtures/kernel-m0/m0_big.erb (>=4200 statements, control flow crossing the
4096-statement block boundary).  Pure ASCII on purpose: the golden is byte
exact on output text, and ASCII keeps the source encoding unambiguous.

Usage: python tools/kernel-oracle/gen_m0_fixture.py [--check]
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIXTURE_DIR = ROOT / "fixtures" / "kernel-m0"

# M0 subset only.  Expected output (5 logical lines, each print+newline):
#   m0-flow / 6 / sum=18 / high / tail=40:"done"
# Expected return_int: 40
FLOW_ERB = """@MAIN
LOCAL = 0
LOCALS = "seed"
PRINTL m0-flow
FOR LOCAL:1, 1, 4
LOCAL = LOCAL + LOCAL:1
NEXT
PRINTVL LOCAL
CALL ADD2(7, 5)
LOCAL = LOCAL + RESULT
PRINTFORML sum={LOCAL}
IF LOCAL > 15
PRINTL high
ELSEIF LOCAL == 15
PRINTL mid
ELSE
PRINTL low
ENDIF
WHILE LOCAL < 20
LOCAL = LOCAL + 1
WEND
REPEAT 2
LOCAL = LOCAL + 10
REND
LOCALS = "done"
PRINTFORML tail={LOCAL}:%LOCALS%
RETURN LOCAL
@ADD2(ARG, ARG:1)
RETURN ARG + ARG:1
"""

BIG_PREFIX_ASSIGN_COUNT = 4060
BIG_FOR_BODY_COUNT = 30
BIG_TAIL_ASSIGN_COUNT = 105

# Minimal ERD keyword table so erbcc's --require-fold data-plane gate has a
# user table (the fixture itself never reads it).  Format: "index,keyword".
ERD_KEYWORDS = "0,m0dummy\n"


def build_big() -> str:
    lines: list[str] = ["@MAIN"]
    lines += [
        "LOCAL = 0",
        "LOCAL:1 = 0",
        "LOCAL:2 = 0",
        "LOCAL:4 = 0",
    ]
    for _ in range(BIG_PREFIX_ASSIGN_COUNT):
        lines.append("LOCAL:1 = LOCAL:1 + 1")
    lines += [
        f"IF LOCAL:1 == {BIG_PREFIX_ASSIGN_COUNT}",
        "WHILE LOCAL:2 < 3",
        "FOR LOCAL:3, 1, 3",
    ]
    for _ in range(BIG_FOR_BODY_COUNT):
        lines.append("LOCAL:4 = LOCAL:4 + 1")
    lines += [
        "NEXT",
        "LOCAL:2 = LOCAL:2 + 1",
        "WEND",
        "ELSE",
        "PRINTL bad",
        "ENDIF",
    ]
    for _ in range(BIG_TAIL_ASSIGN_COUNT):
        lines.append("LOCAL:4 = LOCAL:4 + 1")
    lines += [
        "PRINTFORML big={LOCAL:1}:{LOCAL:4}",
        "RETURN LOCAL:4",
    ]
    return "\n".join(lines) + "\n"


def count_statements(text: str) -> int:
    n = 0
    for raw in text.splitlines():
        line = raw.strip()
        if not line or line.startswith(";") or line.startswith("@"):
            continue
        n += 1
    return n


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--check", action="store_true", help="verify checked-in files match generator output")
    args = ap.parse_args()

    big = build_big()
    big_count = count_statements(big)
    flow_count = count_statements(FLOW_ERB)
    if big_count < 4200:
        print(f"FIXTURE GEN ERROR: m0_big has only {big_count} statements (<4200)", file=sys.stderr)
        return 1

    expected_big = (
        3 * 2 * BIG_FOR_BODY_COUNT + BIG_TAIL_ASSIGN_COUNT
    )
    text = (
        f"m0_flow statements={flow_count}\n"
        f"m0_big statements={big_count} (block=4096, boundary inside IF/WHILE/FOR body)\n"
        f"m0_big expected output: big={BIG_PREFIX_ASSIGN_COUNT}:{expected_big} / return_int={expected_big}\n"
    )
    if args.check:
        ok = True
        for name, want in (("M0KW.ERD", ERD_KEYWORDS), ("m0_flow.erb", FLOW_ERB), ("m0_big.erb", big)):
            p = FIXTURE_DIR / name
            got = p.read_text(encoding="ascii") if p.exists() else None
            if got != want:
                print(f"FIXTURE MISMATCH: {p}", file=sys.stderr)
                ok = False
        print(text, end="")
        return 0 if ok else 1

    FIXTURE_DIR.mkdir(parents=True, exist_ok=True)
    (FIXTURE_DIR / "M0KW.ERD").write_bytes(ERD_KEYWORDS.encode("ascii"))
    (FIXTURE_DIR / "m0_flow.erb").write_bytes(FLOW_ERB.encode("ascii"))
    (FIXTURE_DIR / "m0_big.erb").write_bytes(big.encode("ascii"))
    print(text, end="")
    return 0


if __name__ == "__main__":
    sys.exit(main())
