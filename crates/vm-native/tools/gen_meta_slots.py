#!/usr/bin/env python3
"""导出/校验 vm-native parseMeta JNI 槽表（Rust 单一真源 -> Kotlin 镜像）。

用法（仓库根或任意目录）：
  python crates/vm-native/tools/gen_meta_slots.py --check
      读取 vm-native/src/meta_slots.rs，核对 Rust 常量稠密、无重名，并核对
      core-vm/.../NativeBootMetaLayout.kt 的 META_SLOT_*/META_HEAD_* 完全一致。
      任何缺失/错位/多余条目均返回非零。
  python crates/vm-native/tools/gen_meta_slots.py --emit-kotlin
      从 Rust 真源输出 Kotlin 规范片段；需要实际更新 Kotlin 时由 core-vm
      owner 应用并跑 JVM 单测（本脚本默认不改任何文件）。

无第三方依赖；只读解析，不写文件。
"""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

CRATE_DIR = Path(__file__).resolve().parents[1]
ANDROID_DIR = CRATE_DIR.parents[1]
RUST_SOURCE = CRATE_DIR / "src" / "meta_slots.rs"
KOTLIN_LAYOUT = (
    ANDROID_DIR
    / "core-vm"
    / "src"
    / "jvmMain"
    / "kotlin"
    / "com"
    / "rusera"
    / "port"
    / "core"
    / "nativevm"
    / "NativeBootMetaLayout.kt"
)


def parse_rust(text: str) -> tuple[list[str], dict[str, int], list[tuple[str, str, int]]]:
    block = re.search(r"pub const SLOT_NAMES: \[&str; COUNT\] = \[(.*?)\];", text, re.S)
    if not block:
        raise ValueError("Rust canonical SLOT_NAMES array not found")
    names = re.findall(r'"([A-Z0-9_]+)"', block.group(1))
    consts = {
        name: int(value)
        for name, value in re.findall(r"pub const ([A-Z0-9_]+): usize = (\d+);", text)
    }
    export = re.search(r"pub const HEADER_EXPORT:.*?= \[(.*?)\];", text, re.S)
    if not export:
        raise ValueError("Rust canonical HEADER_EXPORT array not found")
    headers = [
        (rname, kname, consts[rname])
        for rname, kname, _ in re.findall(
            r'\(\s*"([A-Z0-9_]+)",\s*"([A-Z0-9_]+)",\s*([A-Z0-9_]+)\s*,?\s*\)',
            export.group(1),
        )
    ]
    return names, consts, headers


def validate_rust(names: list[str], consts: dict[str, int], headers: list[tuple[str, str, int]]):
    errors: list[str] = []
    if len(names) != 43 or consts.get("COUNT") != 43:
        errors.append(f"Rust slot count must be 43 (names={len(names)}, COUNT={consts.get('COUNT')})")
    if len(set(names)) != len(names):
        errors.append("Rust SLOT_NAMES contains duplicate names")
    for index, name in enumerate(names):
        if consts.get(name) != index:
            errors.append(f"Rust {name}: const={consts.get(name)} expected index={index}")
    if consts.get("HEADER_SLOTS") != 4 or len(headers) != 4:
        errors.append(f"Rust header count must be 4 (consts={consts.get('HEADER_SLOTS')}, rows={len(headers)})")
    for index, (rust_name, kotlin_name, value) in enumerate(headers):
        if value != index:
            errors.append(f"Rust header {rust_name}={value} expected {index} ({kotlin_name})")
        if consts.get(rust_name) != index:
            errors.append(f"Rust header const mismatch {rust_name}: {consts.get(rust_name)} != {index}")
        if not kotlin_name.startswith("META_HEAD_"):
            errors.append(f"Rust header Kotlin name invalid: {kotlin_name}")
    return errors


def render_kotlin(names: list[str], headers: list[tuple[str, str, int]]) -> str:
    lines = ["// Generated from crates/vm-native/src/meta_slots.rs; do not hand-edit."]
    lines += [f"internal const val META_SLOT_{name} = {index}" for index, name in enumerate(names)]
    lines.append(f"internal const val META_SLOT_COUNT = {len(names)}")
    lines.append("")
    lines += [f"internal const val {kotlin_name} = {index}" for _, kotlin_name, index in headers]
    return "\n".join(lines) + "\n"


def check_kotlin(path: Path, names: list[str], headers: list[tuple[str, str, int]]) -> list[str]:
    if not path.is_file():
        return [f"Kotlin layout file missing: {path}"]
    text = path.read_text(encoding="utf-8")
    found_slots = {
        name: int(value)
        for name, value in re.findall(r"const val META_SLOT_([A-Z0-9_]+)\s*=\s*(\d+)", text)
    }
    expected_slots = {name: index for index, name in enumerate(names)}
    expected_slots["COUNT"] = len(names)
    found_heads = {
        name: int(value)
        for name, value in re.findall(r"const val (META_HEAD_[A-Z0-9_]+)\s*=\s*(\d+)", text)
    }
    expected_heads = {kotlin_name: index for _, kotlin_name, index in headers}
    errors: list[str] = []
    for name in sorted(set(expected_slots) | set(found_slots)):
        if expected_slots.get(name) != found_slots.get(name):
            errors.append(
                f"Kotlin META_SLOT_{name}: expected {expected_slots.get(name)}, found {found_slots.get(name)}"
            )
    for name in sorted(set(expected_heads) | set(found_heads)):
        if expected_heads.get(name) != found_heads.get(name):
            errors.append(
                f"Kotlin {name}: expected {expected_heads.get(name)}, found {found_heads.get(name)}"
            )
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="check Rust canonical table and Kotlin mirror")
    mode.add_argument("--emit-kotlin", action="store_true", help="print generated Kotlin snippet")
    args = parser.parse_args()
    try:
        names, consts, headers = parse_rust(RUST_SOURCE.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2
    if args.emit_kotlin:
        errors = validate_rust(names, consts, headers)
        if errors:
            print("\n".join(f"ERROR: {e}" for e in errors), file=sys.stderr)
            return 1
        print(render_kotlin(names, headers), end="")
        return 0
    errors = validate_rust(names, consts, headers)
    errors += check_kotlin(KOTLIN_LAYOUT, names, headers)
    if errors:
        print("\n".join(f"ERROR: {e}" for e in errors), file=sys.stderr)
        return 1
    print(
        f"OK: {len(names)} JNI meta slots + {len(headers)} header slots match "
        f"{KOTLIN_LAYOUT.name} (canonical: meta_slots.rs)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
