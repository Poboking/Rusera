#!/usr/bin/env python3
"""对比 desktop-turn golden 与 Rust realturn-driver 的 events.jsonl。

口径（与 CONTRACT-RUST-KERNEL-WAVE2 §20 对齐）：
* 权威口径是 **文本流**：每条记录的 `(kind, payload)` 序列。
  - `print` 的 payload = `utf16le_hex` 解码后的原始 UTF-16LE 字节（不折叠大小写、
    不改写富文本、不按列宽折行）；
  - `newline` 的 payload = 空字节（golden 的 newline 记录没有 utf16le_hex 字段）。
* `seq` / `step` / `line` 不参与文本流判定；它们逐条比较后单独写进报告，
  只有加 `--require-metadata` 才影响退出码。这样 `step`/`line` 代表宿主采集
  时刻而不稳定时，对拍仍有稳定语义。
* 退出码：0 = 文本流完全一致；1 = 文本流有差异；2 = 输入/参数/解析错误。
* 差异报告给出首个差异下标、两侧记录与 ±context 条上下文（默认 3），
  以及 print/newline/总记录数两侧计数。
* 墙钟计时归一化（默认开启，`--no-normalize-timing` 可关）：开机字典装载行
  `字典加载完毕 用时<N>毫秒` 中的毫秒数是宿主时钟非确定性输出——桌面 golden
  由真实宿主计时（如 711ms），headless Rust driver 不注入宿主时钟、输出 0ms。
  这里只把 `用时[0-9]+毫秒` 这一已知易变 span 掩码成固定占位符（与
  capture_real_turn.py 的 VOLATILE_PATTERNS 同一条口径），掩码计数写进报告；
  除此之外的每条 `(kind, utf16le bytes)` 仍严格比较，不得借归一化放宽任何
  实质文本（富文本标签、空白、换行、标点等差异一律保留为 FAIL）。

用法：
  python compare_real_turn.py --golden <fixture-dir-or-events.jsonl> \
      --actual <run-dir-or-events.jsonl> [--context 3] \
      [--require-metadata] [--json-out report.json] [--no-normalize-timing]
"""

from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path
from typing import Any, Dict, List, Optional, Sequence, Tuple


Record = Dict[str, Any]
StreamItem = Tuple[str, bytes]

# 与 capture_real_turn.py VOLATILE_PATTERNS 保持同一口径：仅开机字典装载墙钟
# 毫秒数易变（headless 无宿主时钟）。新增易变 token 必须先在 golden 生成器侧
# 登记并说明非确定性来源，禁止在这里顺手放宽其它实质文本。
VOLATILE_TEXT_PATTERNS = (re.compile(r"用时[0-9]+毫秒"),)
VOLATILE_MASK = "用时<N>毫秒"


def normalize_print_text(text: str) -> Tuple[str, int]:
    """把已知非确定性墙钟 span 掩码为固定占位符；返回 (文本, 替换次数)。"""
    count = 0
    for pattern in VOLATILE_TEXT_PATTERNS:
        text, n = pattern.subn(VOLATILE_MASK, text)
        count += n
    return text, count


def resolve_events(path: str) -> Path:
    p = Path(path)
    if p.is_dir():
        p = p / "events.jsonl"
    return p


def parse_hex_utf16le(raw: Any, where: str) -> bytes:
    if not isinstance(raw, str):
        raise ValueError(f"{where}: utf16le_hex 不是字符串")
    if len(raw) % 2 != 0:
        raise ValueError(f"{where}: utf16le_hex 长度为奇数")
    try:
        # bytes.fromhex 会忽略空白；先拒绝非十六进制字符和空白，保证严格。
        if any(c not in "0123456789abcdefABCDEF" for c in raw):
            raise ValueError("非十六进制字符")
        return bytes.fromhex(raw)
    except ValueError as exc:
        raise ValueError(f"{where}: utf16le_hex 非法：{exc}") from exc


def load_records(path: Path, normalize_timing: bool = True) -> Tuple[List[Record], int]:
    if not path.is_file():
        raise FileNotFoundError(f"找不到 events.jsonl：{path}")
    records: List[Record] = []
    masked_spans = 0
    with path.open("r", encoding="utf-8") as handle:
        for line_no, line in enumerate(handle, 1):
            if not line.strip():
                continue
            where = f"{path}:{line_no}"
            try:
                obj = json.loads(line)
            except json.JSONDecodeError as exc:
                raise ValueError(f"{where}: JSON 解析失败：{exc}") from exc
            if not isinstance(obj, dict):
                raise ValueError(f"{where}: 记录不是 JSON 对象")
            kind = obj.get("kind")
            if kind == "print":
                if "utf16le_hex" not in obj:
                    raise ValueError(f"{where}: print 记录缺少 utf16le_hex")
                payload = parse_hex_utf16le(obj["utf16le_hex"], where)
                if normalize_timing:
                    text = payload.decode("utf-16-le", errors="strict")
                    text, n = normalize_print_text(text)
                    masked_spans += n
                    payload = text.encode("utf-16-le")
                obj["_payload"] = payload
            elif kind == "newline":
                obj["_payload"] = b""
            else:
                raise ValueError(f"{where}: 未知 kind：{kind!r}")
            obj["_where"] = where
            records.append(obj)
    return records, masked_spans


def stream_of(records: Sequence[Record]) -> List[StreamItem]:
    return [(str(r["kind"]), bytes(r["_payload"])) for r in records]


def metadata_of(record: Optional[Record]) -> Optional[Tuple[Any, Any, Any]]:
    if record is None:
        return None
    return (record.get("seq"), record.get("step"), record.get("line"))


def display_text(payload: bytes, kind: str, limit: int = 140) -> str:
    if kind == "newline":
        return "<newline>"
    text = payload.decode("utf-16-le", errors="replace")
    if len(text) > limit:
        text = text[:limit] + f"…(+{len(text) - limit} chars)"
    return repr(text)


def record_readable_text(record: Optional[Record], limit: int = 2000) -> Optional[str]:
    """差异上下文用：把 print 的 UTF-16LE 载荷解码成可读文本（newline 记为 <newline>）。

    保留原始 hex 证据在 context 的 golden_hex/actual_hex 字段；这里只负责可读解码，
    解码失败用 replace 不抛异常（比较口径仍按原始字节，不受影响）。
    """
    if record is None:
        return None
    if record.get("kind") == "newline":
        return "<newline>"
    payload = bytes(record.get("_payload", b""))
    text = payload.decode("utf-16-le", errors="replace")
    if len(text) > limit:
        text = text[:limit] + f"…(+{len(text) - limit} chars)"
    return text


def format_record(index: int, record: Optional[Record], side: str, limit: int = 140) -> str:
    if record is None:
        return f"[{index}] {side}: <missing>"
    kind = str(record["kind"])
    text = display_text(bytes(record["_payload"]), kind, limit)
    return (
        f"[{index}] {side}: seq={record.get('seq')} step={record.get('step')} "
        f"line={record.get('line')} kind={kind} text={text} ({record['_where']})"
    )


def count_kinds(records: Sequence[Record]) -> Dict[str, int]:
    counts = {"print": 0, "newline": 0}
    for record in records:
        counts[str(record["kind"])] = counts.get(str(record["kind"]), 0) + 1
    return counts


def first_text_diff(g: Sequence[StreamItem], a: Sequence[StreamItem]) -> Optional[int]:
    common = min(len(g), len(a))
    for i in range(common):
        if g[i] != a[i]:
            return i
    if len(g) != len(a):
        return common
    return None


def metadata_diff(
    golden: Sequence[Record], actual: Sequence[Record]
) -> Tuple[Optional[int], int, int]:
    """返回 (首个差异下标, 共同前缀内差异条数, 比较条数)。"""
    common = min(len(golden), len(actual))
    first: Optional[int] = None
    mismatches = 0
    for i in range(common):
        if metadata_of(golden[i]) != metadata_of(actual[i]):
            mismatches += 1
            if first is None:
                first = i
    return first, mismatches, common


def compare(
    golden_dir: str, actual_dir: str, context: int = 3, normalize_timing: bool = True
) -> Dict[str, Any]:
    golden_path = resolve_events(golden_dir)
    actual_path = resolve_events(actual_dir)
    golden, g_masked = load_records(golden_path, normalize_timing)
    actual, a_masked = load_records(actual_path, normalize_timing)
    g_stream = stream_of(golden)
    a_stream = stream_of(actual)
    diff_index = first_text_diff(g_stream, a_stream)
    text_equal = diff_index is None

    # prefix_matches：两侧逐条 (kind, payload) 相等的记录数（公共前缀长度）。
    # 文本完全相等时 = golden_records（两侧等长）；长度不一致时 = min(两侧长度)。
    prefix_matches = 0
    common_len = min(len(g_stream), len(a_stream))
    while prefix_matches < common_len and g_stream[prefix_matches] == a_stream[prefix_matches]:
        prefix_matches += 1

    # 首个差异记录的 step/line（golden 优先；golden 已耗尽时取 actual）。
    diff_record: Optional[Record] = None
    if diff_index is not None:
        if diff_index < len(golden):
            diff_record = golden[diff_index]
        elif diff_index < len(actual):
            diff_record = actual[diff_index]
    first_diff_step = diff_record.get("step") if diff_record is not None else None
    first_diff_line = diff_record.get("line") if diff_record is not None else None

    meta_first, meta_mismatches, meta_compared = metadata_diff(golden, actual)
    report: Dict[str, Any] = {
        "schema": "kernel-oracle-real-turn-compare/v1",
        "criterion": "text-stream (kind, utf16le bytes); metadata compared separately",
        "normalization": {
            "timing_masked": normalize_timing,
            "patterns": [p.pattern for p in VOLATILE_TEXT_PATTERNS],
            "mask": VOLATILE_MASK,
            "golden_masked_spans": g_masked,
            "actual_masked_spans": a_masked,
            "note": "仅掩码 headless 非确定性墙钟计时（用时N毫秒）；其余 (kind, utf16le bytes) 严格比较",
        },
        "golden": str(golden_path),
        "actual": str(actual_path),
        "text_equal": text_equal,
        "metadata_equal": meta_first is None,
        "golden_records": len(golden),
        "actual_records": len(actual),
        "golden_kinds": count_kinds(golden),
        "actual_kinds": count_kinds(actual),
        "first_diff_index": diff_index,
        "first_diff_step": first_diff_step,
        "first_diff_line": first_diff_line,
        "prefix_matches": prefix_matches,
        "first_diff_seq": {
            "golden": golden[diff_index].get("seq") if diff_index is not None and diff_index < len(golden) else None,
            "actual": actual[diff_index].get("seq") if diff_index is not None and diff_index < len(actual) else None,
        },
        "metadata_first_diff_index": meta_first,
        "metadata_mismatch_count_in_common": meta_mismatches,
        "metadata_compared_count": meta_compared,
        "context": [],
    }
    if diff_index is not None:
        start = max(0, diff_index - context)
        stop = min(max(len(golden), len(actual)), diff_index + context + 1)
        for i in range(start, stop):
            g_rec = golden[i] if i < len(golden) else None
            a_rec = actual[i] if i < len(actual) else None
            report["context"].append(
                {
                    "index": i,
                    "golden": format_record(i, g_rec, "G"),
                    "actual": format_record(i, a_rec, "A"),
                    # UTF-16LE 解码可读文本（newline=<newline>）；hex 原文保留在下面字段。
                    "golden_text": record_readable_text(g_rec),
                    "actual_text": record_readable_text(a_rec),
                    "golden_hex": g_rec.get("utf16le_hex") if g_rec is not None else None,
                    "actual_hex": a_rec.get("utf16le_hex") if a_rec is not None else None,
                }
            )
    return report


def print_report(report: Dict[str, Any]) -> None:
    # KPI 摘要一行（suite.py 与人工巡检都靠它）：first_diff=-1 表示文本流完全相等；
    # prefix=P/N 的 N 取 golden_records（两侧逐条相等记录数 / golden 总记录数）。
    idx = report["first_diff_index"]
    print(
        f"first_diff={idx if idx is not None else -1} "
        f"step={report.get('first_diff_step')} line={report.get('first_diff_line')} "
        f"prefix={report['prefix_matches']}/{report['golden_records']} "
        f"golden_records={report['golden_records']} actual_records={report['actual_records']} "
        f"text_equal={report['text_equal']}"
    )
    norm = report.get("normalization") or {}
    if norm.get("timing_masked"):
        print(
            f"normalization: timing mask {norm.get('patterns')} -> {norm.get('mask')} "
            f"(golden_spans={norm.get('golden_masked_spans')}, actual_spans={norm.get('actual_masked_spans')})"
        )
    print(
        f"text_equal={report['text_equal']} "
        f"golden_records={report['golden_records']} actual_records={report['actual_records']} "
        f"golden={report['golden_kinds']} actual={report['actual_kinds']}"
    )
    print(
        f"metadata_equal={report['metadata_equal']} "
        f"first_metadata_diff_index={report['metadata_first_diff_index']} "
        f"metadata_mismatches={report['metadata_mismatch_count_in_common']}"
        f"/{report['metadata_compared_count']}"
    )
    if report["text_equal"]:
        print("TEXT STREAM MATCH")
    else:
        idx = report["first_diff_index"]
        print(
            f"FIRST TEXT DIFF at index {idx} step={report.get('first_diff_step')} "
            f"line={report.get('first_diff_line')} "
            f"(golden_seq={report['first_diff_seq']['golden']}, actual_seq={report['first_diff_seq']['actual']})"
        )
        for row in report["context"]:
            g = row["golden"]
            a = row["actual"]
            if g != a:
                print(f"  * {g}")
                print(f"    {a}")
            else:
                print(f"    {g}  ==  identical")


def main(argv: Optional[Sequence[str]] = None) -> int:
    # Windows 控制台默认 code page 会把对比文本打印成乱码；只改 stdout/stderr
    # 的编码，不改记录口径（比较仍按 UTF-16LE 字节）。
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8")
        except (AttributeError, ValueError):
            pass
    parser = argparse.ArgumentParser(description="Compare real-turn events.jsonl text streams.")
    parser.add_argument("--golden", required=True, help="golden fixture dir or events.jsonl")
    parser.add_argument("--actual", required=True, help="actual run dir or events.jsonl")
    parser.add_argument("--context", type=int, default=3, help="diff context records (default 3)")
    parser.add_argument("--require-metadata", action="store_true", help="step/line/seq differences fail")
    parser.add_argument(
        "--no-normalize-timing",
        action="store_true",
        help="关闭墙钟计时掩码（默认开启：仅掩码 用时N毫秒 这类 headless 非确定性 span）",
    )
    parser.add_argument("--json-out", help="write full report JSON to this path")
    args = parser.parse_args(argv)
    try:
        report = compare(
            args.golden,
            args.actual,
            max(0, args.context),
            normalize_timing=not args.no_normalize_timing,
        )
        if args.json_out:
            with open(args.json_out, "w", encoding="utf-8") as handle:
                json.dump(report, handle, ensure_ascii=False, indent=2)
                handle.write("\n")
        print_report(report)
        if not report["text_equal"]:
            return 1
        if args.require_metadata and not report["metadata_equal"]:
            return 1
        return 0
    except (OSError, ValueError) as exc:
        print(f"compare_real_turn: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
