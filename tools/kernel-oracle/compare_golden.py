#!/usr/bin/env python3
"""Compare JVM-kernel vs Rust-kernel M0 golden output.

Schemas (CONTRACT-RUST-KERNEL §4.4):

events.jsonl -- one JSON object per line:
  {"seq":<u64>,"kind":"print","utf16le_hex":"<lowercase hex, UTF-16LE code units>"}
  {"seq":<u64>,"kind":"newline"}
  `seq` must run 0,1,2,... without gaps.

state.json -- one JSON object:
  {"return_int":<i64>,"rng_state_hex":"","pc":0,"call_depth":0}
  Same key set and same values on both sides. Floats, if present, are compared
  by IEEE-754 bit pattern (string <-> double bits); everything else by exact
  JSON value. M0 omits final_vars (the root frame is gone after return); the
  golden and m0_driver share this four-key schema.

Exit codes: 0 = identical (prints `DIFF=0 EVENTS=<n>`), 1 = difference,
2 = usage / parse error (invalid schema), 3 = BLOCKED (golden or actual
artifact missing/unreadable; printed as `BLOCKED: ...` on stdout+stderr).

Lane V1: a missing golden/actual artifact is never treated as success; it is
reported as BLOCKED with a non-zero exit code so callers cannot silently pass.

Options:
  --golden DIR         directory holding events.jsonl + state.json
  --actual DIR         directory holding events.jsonl + state.json
  --ignore-executed-counts   drop optional keys named executed/executed_count/
                             executed_counts/executed_total/instr_counts from
                             state.json before comparing (M0-3 budget-continuation
                             runs legitimately differ there)
"""
from __future__ import annotations

import argparse
import json
import struct
import sys
from pathlib import Path
from typing import Any

EXIT_OK = 0
EXIT_DIFF = 1
EXIT_USAGE = 2
EXIT_BLOCKED = 3

EXECUTED_KEYS = {
    "executed",
    "executed_count",
    "executed_counts",
    "executed_total",
    "instr_counts",
}


def decode_text(hex_text: str) -> str:
    """Best-effort decode of a UTF-16LE hex payload for human-readable diffs."""
    try:
        return bytes.fromhex(hex_text).decode("utf-16-le", errors="replace")
    except (ValueError, TypeError):
        return f"<invalid hex: {hex_text!r}>"


def load_events(path: Path) -> tuple[list[dict[str, Any]], str | None]:
    events: list[dict[str, Any]] = []
    if not path.exists():
        return events, f"missing file: {path}"
    try:
        raw = path.read_text(encoding="utf-8")
    except OSError as exc:
        return events, f"cannot read {path}: {exc}"
    for lineno, line in enumerate(raw.splitlines(), start=1):
        if not line.strip():
            continue
        try:
            obj = json.loads(line)
        except json.JSONDecodeError as exc:
            return events, f"{path}:{lineno}: invalid JSON: {exc}"
        if not isinstance(obj, dict):
            return events, f"{path}:{lineno}: event is not a JSON object"
        events.append(obj)
    return events, None


def validate_events(events: list[dict[str, Any]], label: str) -> str | None:
    for i, ev in enumerate(events):
        seq = ev.get("seq")
        if not isinstance(seq, int) or isinstance(seq, bool):
            return f"{label}: event line {i + 1}: seq is not an integer: {seq!r}"
        if seq != i:
            return f"{label}: event line {i + 1}: seq={seq} (expected {i}; seq must start at 0 and be contiguous)"
        kind = ev.get("kind")
        if kind not in ("print", "newline"):
            return f"{label}: event line {i + 1}: unknown kind {kind!r}"
        if kind == "print":
            hx = ev.get("utf16le_hex")
            if not isinstance(hx, str):
                return f"{label}: event line {i + 1}: print event lacks utf16le_hex"
            try:
                bytes.fromhex(hx)
            except ValueError:
                return f"{label}: event line {i + 1}: utf16le_hex is not valid hex: {hx!r}"
            if len(hx) % 4 != 0:
                return f"{label}: event line {i + 1}: utf16le_hex length {len(hx)} is not a multiple of 4"
    return None


def describe_event_line(ev: dict[str, Any]) -> str:
    kind = ev.get("kind")
    if kind == "print":
        text = decode_text(ev.get("utf16le_hex", ""))
        return f"seq={ev.get('seq')} kind=print utf16le_hex={ev.get('utf16le_hex')} text={text!r}"
    return f"seq={ev.get('seq')} kind={kind}"


def compare_events(golden: list[dict[str, Any]], actual: list[dict[str, Any]]) -> tuple[bool, list[str]]:
    diffs: list[str] = []
    n = max(len(golden), len(actual))
    for i in range(n):
        if i >= len(golden):
            diffs.append(
                f"events: actual has extra event at line {i + 1}: {describe_event_line(actual[i])} "
                f"(golden has {len(golden)} events)"
            )
            break
        if i >= len(actual):
            diffs.append(
                f"events: actual is missing event at line {i + 1}: {describe_event_line(golden[i])}"
            )
            break
        g, a = golden[i], actual[i]
        fields = ["seq", "kind", "utf16le_hex"]
        for f in sorted(set(g.keys()) | set(a.keys())):
            if f not in fields:
                fields.append(f)
        first_bad = None
        for f in fields:
            if g.get(f) != a.get(f):
                first_bad = f
                break
        if first_bad is not None:
            if first_bad == "utf16le_hex":
                details = (
                    f"field=utf16le_hex golden={g.get(first_bad)!r} actual={a.get(first_bad)!r} "
                    f"golden_text={decode_text(g.get(first_bad, ''))!r} "
                    f"actual_text={decode_text(a.get(first_bad, ''))!r}"
                )
            else:
                details = f"field={first_bad} golden={g.get(first_bad)!r} actual={a.get(first_bad)!r}"
            diffs.append(
                f"events: first difference at line {i + 1}: {details}\n"
                f"  golden: {describe_event_line(g)}\n"
                f"  actual: {describe_event_line(a)}"
            )
            break
    return (len(diffs) == 0), diffs


def kind_name(value: Any) -> str:
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, (int, float)):
        return "float" if isinstance(value, float) else "int"
    if isinstance(value, str):
        return "str"
    if isinstance(value, list):
        return "list"
    if isinstance(value, dict):
        return "dict"
    return type(value).__name__


def as_bits(value: Any) -> str | None:
    """IEEE-754 double bits for float comparisons (hex string or number)."""
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        return struct.pack(">d", float(value)).hex()
    if isinstance(value, str):
        hx = value[2:] if value.lower().startswith("0x") else value
        if len(hx) == 16:
            try:
                int(hx, 16)
                return hx.lower()
            except ValueError:
                return None
    return None


def values_equal(g: Any, a: Any, path: str) -> bool:
    if isinstance(g, bool) or isinstance(a, bool):
        return isinstance(g, bool) and isinstance(a, bool) and g == a
    if isinstance(g, (int, float)) and isinstance(a, (int, float)):
        if isinstance(g, float) or isinstance(a, float):
            return as_bits(g) == as_bits(a)
        return g == a
    if isinstance(g, dict) and isinstance(a, dict):
        return compare_state(g, a, path) == []
    if isinstance(g, list) and isinstance(a, list):
        if len(g) != len(a):
            return False
        return all(values_equal(x, y, f"{path}[{i}]") for i, (x, y) in enumerate(zip(g, a)))
    return type(g) is type(a) and g == a


def compare_state(golden: dict[str, Any], actual: dict[str, Any], prefix: str = "") -> list[str]:
    diffs: list[str] = []
    gk, ak = set(golden.keys()), set(actual.keys())
    for k in sorted(gk - ak):
        label = f"{prefix}.{k}" if prefix else k
        diffs.append(f"state: key missing on actual side: {label} (golden={golden[k]!r})")
    for k in sorted(ak - gk):
        label = f"{prefix}.{k}" if prefix else k
        diffs.append(f"state: unexpected key on actual side: {label} (actual={actual[k]!r})")
    for k in sorted(gk & ak):
        label = f"{prefix}.{k}" if prefix else k
        g, a = golden[k], actual[k]
        if isinstance(g, dict) and isinstance(a, dict):
            diffs.extend(compare_state(g, a, label))
            continue
        if not values_equal(g, a, label):
            extra = ""
            if isinstance(g, (float, int, str)) and isinstance(a, (float, int, str)) and (
                isinstance(g, float) or isinstance(a, float)
            ):
                extra = f" bits golden={as_bits(g)} actual={as_bits(a)}"
            if isinstance(g, str) and isinstance(a, str):
                extra = f" golden_text={decode_text(g) if _looks_like_hex(g) else g!r} " \
                        f"actual_text={decode_text(a) if _looks_like_hex(a) else a!r}"
            diffs.append(
                f"state: field {label} differs: golden={g!r} ({kind_name(g)}) "
                f"actual={a!r} ({kind_name(a)}){extra}"
            )
    return diffs


def _looks_like_hex(s: str) -> bool:
    if len(s) % 4 != 0 or not s:
        return False
    try:
        bytes.fromhex(s)
        return True
    except ValueError:
        return False


def load_state(path: Path) -> tuple[dict[str, Any] | None, str | None]:
    if not path.exists():
        return None, f"missing file: {path}"
    try:
        obj = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return None, f"cannot parse {path}: {exc}"
    if not isinstance(obj, dict):
        return None, f"{path}: state.json is not a JSON object"
    return obj, None


def relative(path: Path, root: Path) -> Path:
    try:
        return path.resolve().relative_to(root.resolve())
    except ValueError:
        return path


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description="Compare M0 kernel golden events/state.")
    ap.add_argument("--golden", required=True, type=Path)
    ap.add_argument("--actual", required=True, type=Path)
    ap.add_argument("--ignore-executed-counts", action="store_true")
    args = ap.parse_args(argv)

    golden_dir: Path = args.golden
    actual_dir: Path = args.actual
    if not golden_dir.is_dir():
        msg = f"golden dir not found: {golden_dir}"
        print(f"compare_golden: {msg}", file=sys.stderr)
        print(f"BLOCKED: {msg}")
        return EXIT_BLOCKED
    if not actual_dir.is_dir():
        msg = f"actual dir not found: {actual_dir}"
        print(f"compare_golden: {msg}", file=sys.stderr)
        print(f"BLOCKED: {msg}")
        return EXIT_BLOCKED

    problems: list[str] = []

    g_events, err = load_events(golden_dir / "events.jsonl")
    if err:
        problems.append(f"golden: {err}")
    a_events, err = load_events(actual_dir / "events.jsonl")
    if err:
        problems.append(f"actual: {err}")

    g_state, err = load_state(golden_dir / "state.json")
    if err:
        problems.append(f"golden: {err}")
    a_state, err = load_state(actual_dir / "state.json")
    if err:
        problems.append(f"actual: {err}")

    if problems:
        for p in problems:
            print(f"compare_golden: {p}", file=sys.stderr)
        missing = [p for p in problems if "missing file" in p]
        if missing:
            for p in missing:
                print(f"BLOCKED: {p}")
            return EXIT_BLOCKED
        return EXIT_USAGE
    assert g_state is not None and a_state is not None

    err = validate_events(g_events, "golden")
    if err:
        print(f"compare_golden: {err}", file=sys.stderr)
        return EXIT_USAGE
    err = validate_events(a_events, "actual")
    if err:
        print(f"compare_golden: {err}", file=sys.stderr)
        return EXIT_USAGE

    if args.ignore_executed_counts:
        g_state = {k: v for k, v in g_state.items() if k not in EXECUTED_KEYS}
        a_state = {k: v for k, v in a_state.items() if k not in EXECUTED_KEYS}

    ok_events, event_diffs = compare_events(g_events, a_events)
    state_diffs = compare_state(g_state, a_state)
    all_diffs = event_diffs + state_diffs

    if not ok_events or state_diffs:
        print("DIFF=1")
        for d in all_diffs:
            print(d)
        print(
            f"summary: events golden={len(g_events)} actual={len(a_events)} "
            f"state golden_keys={sorted(g_state.keys())} actual_keys={sorted(a_state.keys())}"
        )
        return EXIT_DIFF

    print(f"DIFF=0 EVENTS={len(g_events)}")
    return EXIT_OK


if __name__ == "__main__":
    try:
        sys.exit(main())
    except SystemExit:
        raise
    except Exception as exc:  # pragma: no cover - safety net for exit-code contract
        print(f"compare_golden: unexpected error: {exc}", file=sys.stderr)
        sys.exit(EXIT_USAGE)
