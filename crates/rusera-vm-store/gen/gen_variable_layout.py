#!/usr/bin/env python3
"""从 Kotlin 金样导出 Rust 变量布局表与对照金样 TSV（禁止手抄）。

来源（全部只读，位于同一 worktree 的 core-vm）：
  - core-vm/src/jvmMain/kotlin/com/rusera/port/core/vars/SystemLayout.kt
  - core-vm/src/jvmMain/kotlin/com/rusera/port/core/vars/VariableCode.kt
  - core-vm/src/jvmMain/kotlin/com/rusera/port/core/vars/VariableSizes.kt（出厂默认尺寸）

产物：
  - crates/rusera-vm-store/src/layout_generated.rs      （Rust 常量表）
  - crates/rusera-vm-store/tests/data/system_layout_golden.tsv（对照金样：def/csvfile/keyword 三类行）

用法（在任意目录）：python gen/gen_variable_layout.py
"""
from __future__ import annotations

import hashlib
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
CRATE = HERE.parent
REPO = CRATE.parent.parent  # workspace-android
VARS_KT = REPO / "core-vm" / "src" / "jvmMain" / "kotlin" / "com" / "rusera" / "port" / "core" / "vars"
OUT_RS = CRATE / "src" / "layout_generated.rs"
OUT_TSV = CRATE / "tests" / "data" / "system_layout_golden.tsv"


def sha(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def strip_comments(s: str) -> str:
    # 只去行注释（Kotlin 双引号内无 // 出现在本文件）
    return "\n".join(line.split("//")[0] for line in s.splitlines())


def balanced_block(text: str, start: int, open_ch: str, close_ch: str) -> tuple[str, int]:
    """text[start] 之后第一个 open_ch 起，取到配平的 close_ch（含）。"""
    i = text.index(open_ch, start)
    depth = 0
    for j in range(i, len(text)):
        if text[j] == open_ch:
            depth += 1
        elif text[j] == close_ch:
            depth -= 1
            if depth == 0:
                return text[i : j + 1], j
    raise ValueError("unbalanced block")


def parse_val_block(code: str, name: str, open_ch: str, close_ch: str) -> str:
    m = re.search(rf"val {name}\b[^=]*=\s*[A-Za-z]+(?:\.\w+)?\s*", code)
    if not m:
        raise ValueError(f"val {name} not found")
    # 定位等号后第一个 open_ch（跳过泛型 <>
    eq = code.index("=", m.start())
    blk, _ = balanced_block(code, eq, open_ch, close_ch)
    return blk


def main() -> int:
    sl_src = strip_comments((VARS_KT / "SystemLayout.kt").read_text(encoding="utf-8"))
    vc_src = strip_comments((VARS_KT / "VariableCode.kt").read_text(encoding="utf-8"))
    vs_src = strip_comments((VARS_KT / "VariableSizes.kt").read_text(encoding="utf-8"))

    # ---------- VariableCode 常量 ----------
    vc: dict[str, int] = {}
    for m in re.finditer(r"const val (\w+)\s*=\s*(\d+)", vc_src):
        vc[m.group(1)] = int(m.group(2))
    need_vc = [
        "LOWERCASE", "CAN_FORBID", "INTEGER", "STRING", "ARRAY_1D", "ARRAY_2D",
        "ARRAY_3D", "CHARACTER_DATA", "UNCHANGEABLE", "CALC", "EXTENDED", "LOCAL_FLAG", "GLOBAL",
        "SAVE_EXTENDED", "CONSTANT", "GLOBAL_VAR", "GLOBALS_VAR", "ISASSI", "NAME_VAR",
    ]
    missing = [n for n in need_vc if n not in vc]
    if missing:
        raise SystemExit(f"VariableCode 缺常量: {missing}")

    def low(code: int) -> int:
        return code & vc["LOWERCASE"]

    def is_const(code: int) -> bool:
        return (code & vc["UNCHANGEABLE"]) == vc["UNCHANGEABLE"]

    def is_global(code: int) -> bool:
        return code == vc["GLOBAL_VAR"] or code == vc["GLOBALS_VAR"]

    def is_string(code: int) -> bool:
        return (code & vc["STRING"]) == vc["STRING"]

    def dimension(code: int) -> int:
        if code & vc["ARRAY_3D"] == vc["ARRAY_3D"]:
            return 3
        if code & vc["ARRAY_2D"] == vc["ARRAY_2D"]:
            return 2
        if code & vc["ARRAY_1D"] == vc["ARRAY_1D"]:
            return 1
        return 0

    def is_savedata(code: int, name: str) -> bool:
        # 逐分支复刻 VariableCode.kt:296-315
        if code == vc["GLOBAL_VAR"] or code == vc["GLOBALS_VAR"]:
            return True
        if code & vc["SAVE_EXTENDED"] == vc["SAVE_EXTENDED"]:
            return True
        if code & (vc["EXTENDED"] | vc["CALC"] | vc["UNCHANGEABLE"] | vc["LOCAL_FLAG"]) != 0:
            return False
        if name.startswith("NOTUSE_"):
            return False
        vci = low(code)
        masked = code & 673054720
        if masked in (vc["ISASSI"], vc["NAME_VAR"]):
            return vci < 2
        if masked == 1703936:
            return vci < 17
        if masked == 1835008:
            return vci < 0
        if masked == vc["INTEGER"]:
            return vci < 0
        if masked == vc["STRING"]:
            return vci < 0
        if masked == 655360:
            return vci < 60
        if masked == 786432:
            return vci < 1
        return False

    # ---------- SystemLayout 列表 ----------
    pair_lists = [
        "int1D", "str1D", "str0D", "int2D", "int3D",
        "charaInt0D", "charaStr0D", "charaInt1D", "charaStr1D", "charaInt2D",
        "localInt", "localStr", "localFloat", "floatScalar",
        "gameBaseStr", "gameBaseInt", "csvConsts",
    ]
    pairs: dict[str, list[tuple[str, str]]] = {}
    for name in pair_lists:
        blk = parse_val_block(sl_src, name, "(", ")")
        items = re.findall(r'"([^"]+)"\s+to\s+VC\.(\w+)', blk)
        pairs[name] = items
        for _, cname in items:
            if cname not in vc:
                raise SystemExit(f"SystemLayout.{name}: 未知 VC 常量 {cname}")

    pseudo_blk = parse_val_block(sl_src, "pseudo", "(", ")")
    pseudo = re.findall(r'Triple\("([^"]+)",\s*VC\.(\w+),\s*PseudoKind\.(\w+)\)', pseudo_blk)
    for _, cname, _ in pseudo:
        if cname not in vc:
            raise SystemExit(f"SystemLayout.pseudo: 未知 VC 常量 {cname}")

    kw_blk = parse_val_block(sl_src, "keywords", "(", ")")
    keywords = re.findall(
        r'"([^"]+)"\s+to\s+KeywordSpec\("([^"]+)",\s*(\d+)(?:,\s*byDim\s*=\s*(true|false))?\)',
        kw_blk,
    )
    kw_map = {k: (t, int(d), b == "true") for k, t, d, b in keywords}

    csv_blk = parse_val_block(sl_src, "csvFiles", "(", ")")
    csv_files = re.findall(r'"([^"]+)"', csv_blk)

    # ---------- VariableSizes 出厂默认 ----------
    def size_const(name: str) -> int:
        m = re.search(rf"const val {name}\s*=\s*(\d+)", vs_src)
        if not m:
            raise SystemExit(f"VariableSizes 缺常量 {name}")
        return int(m.group(1))

    float_default = size_const("FLOAT_DEFAULT_SIZE")

    def int_array(name: str) -> list[int]:
        m = re.search(rf"val {name}: IntArray = IntArray\(([\w.]+)\) \{{ (\w+) \}}", vs_src)
        if not m:
            raise SystemExit(f"VariableSizes.{name} 解析失败")
        cnt = m.group(1).split(".")[-1]
        cnt_n = int(cnt) if cnt.isdigit() else vc.get(cnt)
        if cnt_n is None:
            cnt_n = size_const(cnt)
        val = m.group(2)
        val_n = int(val) if val.isdigit() else size_const(val)
        return [val_n] * cnt_n

    def int2d_array(name: str) -> list[list[int]]:
        m = re.search(rf"val {name}: Array<IntArray> = Array\((\d+)\) \{{ intArrayOf\(([\d,\s]+)\) \}}", vs_src)
        if not m:
            raise SystemExit(f"VariableSizes.{name} 解析失败")
        dims = [int(x) for x in m.group(2).replace(" ", "").split(",") if x]
        return [dims[:] for _ in range(int(m.group(1)))]

    sizes: dict[str, object] = {
        "int1D": int_array("int1D"),
        "str1D": int_array("str1D"),
        "int2D": int2d_array("int2D"),
        "int3D": int2d_array("int3D"),
        "charaInt1D": int_array("charaInt1D"),
        "charaStr1D": int_array("charaStr1D"),
        "float1D": int_array("float1D"),
    }
    m = re.search(r"val charaInt2D: Array<IntArray> = arrayOf\(intArrayOf\(([\d,\s]+)\)\)", vs_src)
    if not m:
        raise SystemExit("VariableSizes.charaInt2D 解析失败")
    sizes["charaInt2D"] = [[int(x) for x in m.group(1).replace(" ", "").split(",") if x]]
    m = re.search(r"val maxDataList: IntArray = intArrayOf\((.*?)\)", vs_src, re.S)
    if not m:
        raise SystemExit("VariableSizes.maxDataList 解析失败")
    sizes["maxDataList"] = [int(x) for x in re.findall(r"\d+", m.group(1))]
    assert len(sizes["maxDataList"]) == 29, sizes["maxDataList"]

    # init 覆盖行：int1D[3] = 10000 / int1D[60] = maxDataList[6] / ...
    vs_class = vs_src[vs_src.index("class VariableSizes"):]
    init_blk, _ = balanced_block(vs_class, vs_class.index("init {") + len("init "), "{", "}")
    for m in re.finditer(r"(int1D|str1D|charaInt1D)\[(\d+)\]\s*=\s*([^\n]+)", init_blk):
        arr, idx, rhs = m.group(1), int(m.group(2)), m.group(3).strip()
        mm = re.fullmatch(r"maxDataList\[(\d+)\]", rhs)
        if mm:
            val = sizes["maxDataList"][int(mm.group(1))]
        else:
            val = int(rhs)
        sizes[arr][idx] = val  # type: ignore[index]

    # ---------- 生成金样行（Kotlin 注册顺序） ----------
    rows: list[list[str]] = []

    def emit(name: str, storage: str, index: int, code: int, typ: str, dims: list[int],
             writable: bool, glob: bool, savedata: bool, pseudo_kind: str = "",
             keyword: tuple[str, int, bool] | None = None) -> None:
        if keyword is None:
            keyword = kw_map.get(name)
        kt, kd, kb = (keyword if keyword else ("-", -1, False))
        rank = len(dims)
        d = dims + [0] * (3 - rank)
        rows.append([
            "def", name, storage, str(index), str(code), typ, str(rank),
            str(d[0]), str(d[1]), str(d[2]),
            "1" if writable else "0", "1" if glob else "0", "1" if savedata else "0",
            pseudo_kind, kt, str(kd), "1" if kb else "0",
        ])

    def pair_storage(name: str, storage: str, typ: str, get_dims, writable=None, glob_from_code=True) -> None:
        for nm, cname in pairs[name]:
            code = vc[cname]
            idx = low(code)
            dims = get_dims(idx)
            emit(nm, storage, idx, code, typ,
                 dims,
                 (not is_const(code)) if writable is None else writable,
                 is_global(code) if glob_from_code else False,
                 is_savedata(code, nm))

    # buildIntegerArrays: int1D, int2D, int3D
    pair_storage("int1D", "GInt1", "Int", lambda i: [sizes["int1D"][i]])
    pair_storage("int2D", "GInt2", "Int", lambda i: list(sizes["int2D"][i]))
    pair_storage("int3D", "GInt3", "Int", lambda i: list(sizes["int3D"][i]))
    # buildStringArrays: str1D, str0D
    pair_storage("str1D", "GStr1", "Str", lambda i: [sizes["str1D"][i]])
    for nm, cname in pairs["str0D"]:
        code = vc[cname]
        emit(nm, "GStr0", 0, code, "Str", [], True, False, is_savedata(code, nm))
    # buildCharacterArrays
    pair_storage("charaInt0D", "CInt0", "Int", lambda i: [], writable=True)
    pair_storage("charaStr0D", "CStr0", "Str", lambda i: [], writable=True)
    pair_storage("charaInt1D", "CInt1", "Int", lambda i: [sizes["charaInt1D"][i]], writable=True)
    pair_storage("charaStr1D", "CStr1", "Str", lambda i: [sizes["charaStr1D"][i]], writable=True)
    pair_storage("charaInt2D", "CInt2", "Int", lambda i: list(sizes["charaInt2D"][i]), writable=True)
    # buildLocals
    pair_storage("localInt", "LocalInt", "Int", lambda i: [sizes["int1D"][i]], writable=True, glob_from_code=False)
    pair_storage("localStr", "LocalStr", "Str", lambda i: [sizes["str1D"][i]], writable=True, glob_from_code=False)
    # buildFloats
    for nm, cname in pairs["localFloat"]:
        code = vc[cname]
        idx = low(code)
        emit(nm, "LocalFloat", idx, code, "Float", [sizes["float1D"][idx]], True, False, is_savedata(code, nm))
    for nm, cname in pairs["floatScalar"]:
        code = vc[cname]
        idx = low(code)
        emit(nm, "Float0", idx, code, "Float", [], True, False, is_savedata(code, nm))
    # buildPseudo
    for nm, cname, kind in pseudo:
        code = vc[cname]
        rank = dimension(code)
        typ = "Str" if is_string(code) else "Int"
        emit(nm, "Pseudo", 0, code, typ, [0] * rank, not is_const(code), False, False, kind)
    for nm, cname in pairs["gameBaseStr"]:
        code = vc[cname]
        emit(nm, "Pseudo", 0, code, "Str", [], False, False, False, "GAMEBASE_STR")
    for nm, cname in pairs["gameBaseInt"]:
        code = vc[cname]
        emit(nm, "Pseudo", 0, code, "Int", [], False, False, False, "GAMEBASE_INT")
    # buildCsvConstants
    for nm, cname in pairs["csvConsts"]:
        code = vc[cname]
        slot = low(code)
        emit(nm, "Csv", slot, code, "Str", [sizes["maxDataList"][slot]], False, False, False)

    # ---------- Rust 常量表 ----------
    def rs_pair_list(name: str, key: str) -> str:
        items = ",\n".join(f'    (r#"{nm}"#, {vc[cname]})' for nm, cname in pairs[key])
        return f"pub const {name}: &[(&str, u32)] = &[\n{items}\n];\n\n"

    def rname_parts(prefix: str) -> str:
        return prefix

    def rname(kind: str) -> str:
        special = {
            "GAMEBASE_STR": "GameBaseStr",
            "GAMEBASE_INT": "GameBaseInt",
            "RAND": "Rand",
            "CHARANUM": "CharaNum",
            "LASTLOAD_TEXT": "LastLoadText",
            "LASTLOAD_VERSION": "LastLoadVersion",
            "LASTLOAD_NO": "LastLoadNo",
            "LINECOUNT": "LineCount",
            "ISTIMEOUT": "IsTimeout",
            "INT_MAX": "IntMax",
            "INT_MIN": "IntMin",
            "EMUERA_VERSION": "EmueraVersion",
            "WINDOW_TITLE": "WindowTitle",
            "MONEYLABEL": "MoneyLabel",
            "DRAWLINESTR": "DrawLineStr",
            "DEBUG_FILE": "DebugFile",
            "DEBUG_FUNCTION": "DebugFunction",
            "DEBUG_LINE": "DebugLine",
        }
        return special[kind]

    rs = [
        "// @generated by gen/gen_variable_layout.py — DO NOT EDIT.\n",
        f"// sources: SystemLayout.kt sha256:{sha(VARS_KT / 'SystemLayout.kt')}\n",
        f"//          VariableCode.kt   sha256:{sha(VARS_KT / 'VariableCode.kt')}\n",
        f"//          VariableSizes.kt  sha256:{sha(VARS_KT / 'VariableSizes.kt')}\n",
        "// 复跑：python crates/rusera-vm-store/gen/gen_variable_layout.py\n",
        "\n",
        "use crate::layout::PseudoKind;\n",
        "\n",
    ]
    for lst, rsname in [
        ("int1D", "INT1D"), ("str1D", "STR1D"), ("str0D", "STR0D"), ("int2D", "INT2D"),
        ("int3D", "INT3D"), ("charaInt0D", "CHARA_INT0D"), ("charaStr0D", "CHARA_STR0D"),
        ("charaInt1D", "CHARA_INT1D"), ("charaStr1D", "CHARA_STR1D"), ("charaInt2D", "CHARA_INT2D"),
        ("localInt", "LOCAL_INT"), ("localStr", "LOCAL_STR"), ("localFloat", "LOCAL_FLOAT"),
        ("floatScalar", "FLOAT_SCALAR"), ("gameBaseStr", "GAMEBASE_STR"), ("gameBaseInt", "GAMEBASE_INT"),
        ("csvConsts", "CSV_CONSTS"),
    ]:
        rs.append(rs_pair_list(rsname, lst))

    rs.append("pub const PSEUDO: &[(&str, u32, PseudoKind)] = &[\n" + ",\n".join(
        f'    (r#"{nm}"#, {vc[cname]}, PseudoKind::{rname(kind)})' for nm, cname, kind in pseudo
    ) + "\n];\n\n")

    rs.append("pub const CSV_FILES: &[&str] = &[\n" + ",\n".join(f'    "{f}"' for f in csv_files) + "\n];\n\n")

    rs.append("pub const KEYWORDS: &[(&str, &str, i32, bool)] = &[\n" + ",\n".join(
        f'    (r#"{k}"#, r#"{t}"#, {d}, {"true" if b else "false"})' for k, t, d, b in keywords
    ) + "\n];\n\n")

    rs.append("// VariableCode 标志位（十进制，逐值来自 VariableCode.kt）\n")
    for cname in [
        "LOWERCASE", "CAN_FORBID", "INTEGER", "STRING", "ARRAY_1D", "ARRAY_2D",
        "ARRAY_3D", "CHARACTER_DATA", "UNCHANGEABLE", "CALC", "EXTENDED", "LOCAL_FLAG", "GLOBAL",
        "SAVE_EXTENDED", "CONSTANT", "GLOBAL_VAR", "GLOBALS_VAR", "ISASSI", "NAME_VAR",
    ]:
        rs.append(f"pub const VC_{cname}: u32 = {vc[cname]};\n")

    # 自检：名字唯一
    names = [r[1] for r in rows]
    if len(names) != len(set(names)):
        dup = sorted({n for n in names if names.count(n) > 1})
        raise SystemExit(f"Kotlin 注册名重复（应已被 registry add 拦截）: {dup}")

    OUT_RS.parent.mkdir(parents=True, exist_ok=True)
    OUT_RS.write_text("".join(rs), encoding="utf-8")

    # ---------- 金样 TSV ----------
    lines = ["# @generated by gen/gen_variable_layout.py — Kotlin 金样（SystemLayout.kt+VariableCode.kt+VariableSizes.kt）"]
    lines.append("# kind\tname\tstorage\tindex\tcode\ttyp\trank\td0\td1\td2\twritable\tglobal\tsavedata\tpseudo\tkeyword_table\tkeyword_dim\tkeyword_by_dim")
    for r in rows:
        lines.append("\t".join(r))
    for slot, f in enumerate(csv_files):
        lines.append("\t".join(["csvfile", str(slot), f]))
    for k, (t, d, b) in kw_map.items():
        lines.append("\t".join(["keyword", k, t, str(d), "1" if b else "0"]))
    OUT_TSV.parent.mkdir(parents=True, exist_ok=True)
    OUT_TSV.write_text("\n".join(lines) + "\n", encoding="utf-8")

    print(f"wrote {OUT_RS.relative_to(CRATE)} ({len(rs)} lines), defs={len(rows)} csv_files={len(csv_files)} keywords={len(kw_map)}")
    print(f"wrote {OUT_TSV.relative_to(CRATE)} ({len(lines)} lines)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
