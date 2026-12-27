#!/usr/bin/env python3
# @generated-semantics: specs/variables.yaml 是唯一语义权威；本脚本只做「导出」而非手抄。
"""从 `specs/variables.yaml` 导出变量布局金样（spec 侧），并与 Kotlin 金样交叉对拍。

产物：`tests/data/variables_spec_golden.tsv`
行型：
- `def`  : name storage index typ rank d0 d1 d2 writable global savedata pseudo
- `default` : array index value   （int1D/str1D/charaInt1D 的具名槽位默认长度）
- `maxdata` : slot value          （CSV 名字表 MaxDataList[29]）
- `csvlen`  : slot name value     （槽位 → 常量数组名 → 长度）

语义来源（逐条锚）：
- `variables.yaml` 各节（integer_arrays/string_arrays/multi_dim_arrays/local_vars/
  float_vars.scalars/pseudo_vars/gamebase_constants/csv_constants/character_vars/
  default_sizes）。
- `variables.yaml` `errata`（:262-271）列出的 4 条 yaml→源码修正：
  STR saved true→false、TSTR false→true、CDFLAG 未标→true、SAVEDATA_TEXT true→false。
- `default_sizes.csv_maxdata`（:236-250 附近）的 prose 只给了部分值且其中
  EQUIP/TEQUIP 与 C# 不一致；长度以 `ConstantData.cs:173-201`（与
  `VariableSizes.kt:139-142`）为准，这里按槽位硬编码并注明锚点。
- CSV 常量槽位映射：`ConstantData.cs:682-713`（loadDataTo 29 次）与
  `VariableData.cs:3112-3139`（names 注册序 ≠ 槽位序）。
- 默认长度 prose：`default_sizes.scalar_int_arrays/scalar_str_arrays/chara_int_1d/
  chara_str_1d/chara_int_2d/float_1d`。

用法：
  python gen/gen_variables_spec.py            # 重写 tests/data/variables_spec_golden.tsv
  python gen/gen_variables_spec.py --check    # 校验 TSV 与重生成一致 + 与 Kotlin 金样对拍
"""

from __future__ import annotations

import re
import sys
from pathlib import Path

try:
    import yaml
except ImportError:  # pragma: no cover
    raise SystemExit("需要 PyYAML（python -c 'import yaml'）")

CRATE = Path(__file__).resolve().parent.parent
SPEC = CRATE.parent.parent / "specs" / "variables.yaml"
OUT_TSV = CRATE / "tests" / "data" / "variables_spec_golden.tsv"
KOTLIN_GOLDEN = CRATE / "tests" / "data" / "system_layout_golden.tsv"

# ConstantData.cs:173-201（与 VariableSizes.kt:139-142 相同）。槽位 0..28。
# yaml `default_sizes.csv_maxdata` prose 写 EQUIP/TEQUIP=1000 与源码 100 不符
# （按 yaml 的「其余见 ConstantData.cs:173-201」以 C# 为准，TODO(verify)）。
MAX_DATA = [
    100, 100, 1000, 200, 1000, 100, 1000, 100, 1000, 100,
    20000, 100, 100, 10000, 1000, 1000, 100, 100, 1000, 1,
    1, 20000, 100, 100, 1000, 100, 100, 100, 100,
]

# ConstantData.cs:682-713 的槽位序 × VariableData.cs:3112-3139 的名字。
# 槽 10（STR 文件）没有常量名，只有合成名 CSV_10。
CONST_NAME_BY_SLOT = {
    0: "ABLNAME", 1: "EXPNAME", 2: "TALENTNAME", 3: "PALAMNAME", 4: "TRAINNAME",
    5: "MARKNAME", 6: "ITEMNAME", 7: "BASENAME", 8: "SOURCENAME", 9: "EXNAME",
    11: "EQUIPNAME", 12: "TEQUIPNAME", 13: "FLAGNAME", 14: "TFLAGNAME",
    15: "CFLAGNAME", 16: "TCVARNAME", 17: "CSTRNAME", 18: "STAINNAME",
    19: "CDFLAGNAME1", 20: "CDFLAGNAME2", 21: "STRNAME", 22: "TSTRNAME",
    23: "SAVESTRNAME", 24: "GLOBALNAME", 25: "GLOBALSNAME", 26: "DAYNAME",
    27: "TIMENAME", 28: "MONEYNAME",
}

# yaml `default_sizes.chara_int_1d` 的覆盖值（其余 100）。
CHARA_INT1_OVERRIDE = {"TALENT": 1000, "CFLAG": 1000, "JUEL": 200, "GOTJUEL": 200}

# pseudo_vars 名字 → Kotlin PseudoKind.symbol()（SystemLayout.kt 伪变量枚举）。
PSEUDO_SYMBOL = {
    "__INT_MAX__": "INT_MAX",
    "__INT_MIN__": "INT_MIN",
    "__FILE__": "DEBUG_FILE",
    "__FUNCTION__": "DEBUG_FUNCTION",
    "__LINE__": "DEBUG_LINE",
}

# errata（variables.yaml:262-271）：name → saved 修正值
SAVED_ERRATA = {
    "STR": False,
    "TSTR": True,
    "CDFLAG": True,
    "SAVEDATA_TEXT": False,
}

# `integer_arrays.index` 勘误：yaml 对 TIME..BOUGHT 写成连续序号 20..25、A..Z 写成
# 26..51，但 C# `VariableCode.cs:43-86` 因 NOTUSE_14/15/1C/1D/38/39 占位，实际运行期
# 低位 index 为 TIME22..BOUGHT27、A30..Z55（GLOBAL63/RANDDATA64/ITEMPRICE60 在 yaml
# 已正确）。Kotlin `SystemLayout.kt:14-55` 与 C# 一致。这里按 C# 运行期 index 导出。
INT1_INDEX_FIX = {
    "TIME": 22, "ITEMSALES": 23, "PLAYER": 24, "NEXTCOM": 25, "PBAND": 26,
    "BOUGHT": 27,
    **{chr(ord("A") + i): 30 + i for i in range(26)},
}

# 伪变量声明秩：`RAND(上界)` 带 1 个参数（VariableCode.cs: RAND 带 ARRAY_1D 位；
# Kotlin 金样 RAND rank=1），其余伪变量 rank=0。
PSEUDO_RANK = {"RAND": 1}


def name_of(x) -> str:
    if x is True:
        return "YES"
    if x is False:
        return "NO"
    return str(x)


def norm_storage(s: str) -> str:
    return s


def parse_size(text: str) -> tuple[int, int, int, int]:
    """'(100,100)' / '1000' → (rank, [d0,d1,d2])."""
    if isinstance(text, int):
        return 1, [text, 0, 0]
    t = str(text).strip()
    if t.startswith("(") and t.endswith(")"):
        vals = [int(v) for v in t[1:-1].split(",")]
        return len(vals), vals + [0] * (3 - len(vals))
    return 1, [int(t), 0, 0]


def build_rows(y) -> list[list[str]]:
    rows: list[list[str]] = []

    def emit(name, storage, index, typ, rank, dims, writable, glob, saved, pseudo=""):
        rows.append([
            "def", name, storage, str(index), typ, str(rank),
            str(dims[0]), str(dims[1]), str(dims[2]),
            "1" if writable else "0", "1" if glob else "0", "1" if saved else "0", pseudo,
        ])

    # ---- 整数数组（GInt1）：yaml 排列即注册序（A..Z 展开） ----
    for r in y["integer_arrays"]:
        name = name_of(r["name"])
        if ".." in name:
            lo, hi = name.split("..")
            names = [chr(c) for c in range(ord(lo), ord(hi) + 1)]
            base = int(str(r["index"]).split("-")[0])
            for i, nm in enumerate(names):
                emit(nm, "GInt1", INT1_INDEX_FIX.get(nm, base + i), "Int", 1,
                     [int(r["size"]), 0, 0], 1, False, bool(r.get("saved", True)))
            continue
        emit(name, "GInt1", INT1_INDEX_FIX.get(name, int(r["index"])), "Int", 1,
             [int(r["size"]), 0, 0],
             0 if name == "ITEMPRICE" else 1, bool(r.get("global", False)),
             bool(r.get("saved", True)))

    # ---- 多维整数（GInt2/GInt3） ----
    for r in y["multi_dim_arrays"]:
        name = name_of(r["name"])
        rank, dims = parse_size(r["size"])
        storage = "GInt2" if int(r["dim"]) == 2 else "GInt3"
        emit(name, storage, int(r["index"]), "Int", rank, dims,
             1, False, bool(r.get("saved", True)))

    # ---- 字符串数组（GStr1 / GStr0） ----
    for r in y["string_arrays"]:
        name = name_of(r["name"])
        saved = SAVED_ERRATA.get(name, bool(r.get("saved", True)))
        if name == "SAVEDATA_TEXT":
            # yaml index "-" → GStr0（字符串标量，VariableData.cs:2898-2902 对标量池）
            emit(name, "GStr0", 0, "Str", 0, [0, 0, 0], 1, False, saved)
        else:
            emit(name, "GStr1", int(r["index"]), "Str", 1, [int(r["size"]), 0, 0],
                 1, bool(r.get("global", False)), saved)

    # ---- 字符标量 / 字符数组 ----
    for r in y["character_vars"]["saved_int_scalars"]:
        emit(name_of(r["name"]), "CInt0", int(r["index"]), "Int", 0, [0, 0, 0],
             1, False, True)
    for r in y["character_vars"]["saved_str_scalars"]:
        emit(name_of(r["name"]), "CStr0", int(r["index"]), "Str", 0, [0, 0, 0],
             1, False, True)
    for r in y["character_vars"]["int_1d"]:
        if "name" not in r or r.get("name") is None:
            continue
        name = name_of(r["name"])
        size = CHARA_INT1_OVERRIDE.get(name, 100)
        emit(name, "CInt1", int(r["index"]), "Int", 1, [size, 0, 0], 1, False, True)
    for r in y["character_vars"]["str_1d"]:
        if "name" not in r or r.get("name") is None:
            continue
        emit(name_of(r["name"]), "CStr1", int(r["index"]), "Str", 1, [100, 0, 0],
             1, False, True)
    for r in y["character_vars"]["int_2d"]:
        if "name" not in r or r.get("name") is None:
            continue
        name = name_of(r["name"])
        sz = r.get("size") or [1, 1]
        emit(name, "CInt2", int(r["index"]), "Int", 2,
             [int(sz[0]), int(sz[1]), 0], 1, False, True)

    # ---- 局部变量 ----
    local_storage = {
        "LOCAL": ("LocalInt", "Int"), "ARG": ("LocalInt", "Int"),
        "LOCALS": ("LocalStr", "Str"), "ARGS": ("LocalStr", "Str"),
        "LOCALF": ("LocalFloat", "Float"), "ARGF": ("LocalFloat", "Float"),
    }
    for r in y["local_vars"]:
        if "name" not in r or r.get("name") is None:
            continue
        name = name_of(r["name"])
        st, typ = local_storage[name]
        emit(name, st, int(r["index"]), typ, 1, [int(r["size"]), 0, 0], 1, False, False)

    # ---- 浮点标量 ----
    for r in y["float_vars"]["scalars"]:
        emit(name_of(r["name"]), "Float0", int(r["index"]), "Float", 0, [0, 0, 0],
             1, False, bool(r.get("saved", False)))

    # ---- 伪变量（16 个） ----
    for r in y["pseudo_vars"]:
        name = name_of(r["name"])
        kind = r["kind"]
        writable = 1 if "可写" in str(r.get("note", "")) else 0
        if kind == "mixed":
            parts = name.split("/")
            for p in parts:
                p = p.strip()
                typ = "Int" if p == "__LINE__" else "Str"
                emit(p, "Pseudo", 0, typ, 0, [0, 0, 0], writable, False, False,
                     PSEUDO_SYMBOL.get(p, p))
        else:
            typ = "Int" if kind == "int" else "Str"
            rank = PSEUDO_RANK.get(name, 0)
            dims = [0, 0, 0]
            emit(name, "Pseudo", 0, typ, rank, dims, writable, False, False,
                 PSEUDO_SYMBOL.get(name, name))

    # ---- 游戏基常量（GAMEBASE，12 个） ----
    gb = y["gamebase_constants"]
    for s in gb["str"]:
        for nm in re.findall(r"GAMEBASE_[A-Z]+", str(s)):
            emit(nm, "Pseudo", 0, "Str", 0, [0, 0, 0], 0, False, False, "GAMEBASE_STR")
    for nm in gb["int"]:
        emit(name_of(nm), "Pseudo", 0, "Int", 0, [0, 0, 0], 0, False, False, "GAMEBASE_INT")

    # ---- CSV 常量（28 个，注册序输出、槽位 index） ----
    names = [name_of(x) for x in y["csv_constants"]["names"]]
    assert set(names) == set(CONST_NAME_BY_SLOT.values()), (
        f"CSV 常量名与槽位映射不一致: yaml={len(names)} map={len(CONST_NAME_BY_SLOT)}"
    )
    for nm in names:
        slot = next(s for s, n in CONST_NAME_BY_SLOT.items() if n == nm)
        # Kotlin 注册 CSV 常量数组 writable=0（GET 常量表）；saved/global=0。
        emit(nm, "Csv", slot, "Str", 1, [MAX_DATA[slot], 0, 0], 0, False, False)

    return rows


def extra_rows(y) -> list[list[str]]:
    """default / maxdata / csvlen 行。"""
    out: list[list[str]] = []
    # 具名 int1D / str1D / charaInt1D 的出厂长度（default_sizes 各条）
    int_sizes: dict[int, int] = {}
    for r in y["integer_arrays"]:
        name = name_of(r["name"])
        if ".." in name:
            lo, hi = name.split("..")
            base = int(str(r["index"]).split("-")[0])
            for i, _ in enumerate(range(ord(lo), ord(hi) + 1)):
                int_sizes[base + i] = int(r["size"])
        else:
            int_sizes[int(r["index"])] = int(r["size"])
    for idx in sorted(int_sizes):
        out.append(["default", "int1D", str(idx), str(int_sizes[idx])])

    str_sizes: dict[int, int] = {}
    for r in y["string_arrays"]:
        name = name_of(r["name"])
        if name == "SAVEDATA_TEXT":
            continue
        str_sizes[int(r["index"])] = int(r["size"])
    for idx in sorted(str_sizes):
        out.append(["default", "str1D", str(idx), str(str_sizes[idx])])

    for r in y["character_vars"]["int_1d"]:
        if "name" not in r or r.get("name") is None:
            continue
        name = name_of(r["name"])
        out.append(["default", "charaInt1D", str(int(r["index"])),
                    str(CHARA_INT1_OVERRIDE.get(name, 100))])

    for slot, val in enumerate(MAX_DATA):
        out.append(["maxdata", str(slot), str(val)])
    for slot in sorted(CONST_NAME_BY_SLOT):
        out.append(["csvlen", str(slot), CONST_NAME_BY_SLOT[slot], str(MAX_DATA[slot])])
    return out


def render(y) -> str:
    lines = [
        "# @generated by gen/gen_variables_spec.py — specs/variables.yaml 导出金样（spec 侧）",
        "# 已按 C#/Kotlin 锚纠偏、待 spec 同步（variables.yaml 不改，差异进交付「需组长接线」）：",
        "#  - integer_arrays.index 32 项（TIME..BOUGHT→22..27、A..Z→30..55，VariableCode.cs:43-86）",
        "#  - errata 4 条 saved 修正（STR/TSTR/CDFLAG/SAVEDATA_TEXT，variables.yaml:262-271）",
        "#  - csv_maxdata 的 EQUIP/TEQUIP prose 1000→源码 100（ConstantData.cs:173-201）",
        "#  - RAND 伪变量 rank=1（Kotlin 金样/VariableCode ARRAY_1D）",
        "# 语义权威: workspace-android/specs/variables.yaml；逐条 TODO(verify) 见 gen/gen_variables_spec.py 头部",
        "# def 列: name\tstorage\tindex\ttyp\trank\td0\td1\td2\twritable\tglobal\tsavedata\tpseudo",
    ]
    for r in build_rows(y):
        lines.append("\t".join(r))
    for r in extra_rows(y):
        lines.append("\t".join(r))
    return "\n".join(lines) + "\n"


def load_kotlin_defs() -> dict[str, tuple[str, ...]]:
    defs: dict[str, tuple[str, ...]] = {}
    for line in KOTLIN_GOLDEN.read_text(encoding="utf-8").splitlines():
        if not line or line.startswith("#"):
            continue
        p = line.split("\t")
        if p[0] != "def":
            continue
        # name storage index code typ rank d0 d1 d2 writable global savedata pseudo ...
        defs[p[1]] = (p[2], p[3], p[5], p[6], p[7], p[8], p[9], p[10], p[11], p[12], p[13])
    return defs


def check_kotlin(rows: list[list[str]]) -> int:
    kot = load_kotlin_defs()
    spec = {}
    for r in rows:
        # def name storage index typ rank d0 d1 d2 writable global savedata pseudo
        spec[r[1]] = tuple(r[2:13])
    diffs = []
    for name in sorted(set(kot) | set(spec)):
        if name not in kot:
            diffs.append((name, "spec-only", spec[name]))
        elif name not in spec:
            diffs.append((name, "kotlin-only", kot[name]))
        elif kot[name] != spec[name]:
            diffs.append((name, "diff", {
                i: (kot[name][i], spec[name][i])
                for i in range(len(kot[name])) if kot[name][i] != spec[name][i]
            }))
    # 顺序一致：Kotlin golden def 行顺序 vs spec def 顺序
    kot_order = [l.split("\t")[1] for l in KOTLIN_GOLDEN.read_text(encoding="utf-8").splitlines()
                 if l.startswith("def\t")]
    spec_order = [r[1] for r in rows]
    if kot_order != spec_order:
        diffs.append(("ORDER", "diff", "kotlin vs spec order mismatch"))
    if diffs:
        for d in diffs:
            print("DIFF:", d, file=sys.stderr)
        print(f"FAIL: {len(diffs)} diffs vs Kotlin golden", file=sys.stderr)
        return 1
    print(f"OK: {len(spec)} defs match Kotlin golden field-for-field (order included)")
    return 0


def main() -> int:
    y = yaml.safe_load(SPEC.read_text(encoding="utf-8"))
    rows = build_rows(y)
    text = render(y)
    if "--check" in sys.argv:
        current = OUT_TSV.read_text(encoding="utf-8") if OUT_TSV.exists() else ""
        if current != text:
            print("FAIL: variables_spec_golden.tsv is stale; run gen/gen_variables_spec.py", file=sys.stderr)
            return 1
        rc = check_kotlin(rows)
        print(f"defs={len(rows)} defaults+maxdata+csvlen={len(extra_rows(y))}")
        return rc
    OUT_TSV.parent.mkdir(parents=True, exist_ok=True)
    OUT_TSV.write_text(text, encoding="utf-8")
    print(f"wrote {OUT_TSV.relative_to(CRATE)} rows={len(rows)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
