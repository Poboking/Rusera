#!/usr/bin/env python3
"""Lane V1 shared path resolution and BLOCKED semantics for the kernel oracle matrix.

Rules (CONTRACT-RUST-KERNEL §4.6, lane V1 addendum):
- A required artifact that is missing, unreadable or digest-mismatched is reported as
  ``BLOCKED`` and maps to exit code 3.  It is never treated as success and never
  silently skipped.
- The real ``program.erbc`` four-piece is never copied into fixtures: it is resolved
  from (1) an explicit CLI value, (2) env ``RUSERA_REAL_ERBC_DIR``, (3) the pointer
  file ``fixtures/kernel-m0/real-erbc/pointer.json`` default_dir.  The expected
  bytes + sha256 live in that pointer file; mismatch (for example the decoy nested
  ``erbc.v1/erbc.v1``) is BLOCKED.
- ``--allow-manifest-drift`` (``verify_real_erbc(allow_manifest_drift=True)``) is a
  narrow, explicit exemption for ``manifest.txt`` only: that file records the
  rebuild-time absolute corpus-root path plus compiler fingerprint/patch traces, so
  rebuilding the same three semantic artifacts on another host changes its bytes/sha
  (see pointer ``superseded``: 768607 vs 768604). The exemption is granted only after
  ``program.erbc`` / ``program.meta`` / ``program.stmt.idx`` match the pointer
  byte-for-byte; any primary-artifact mismatch still raises BlockedError. The
  exemption never rewrites pointer.json or fixtures, and the caller must surface the
  returned warnings.
- The game root is resolved from (1) explicit CLI value, (2) env ``RUSERA_GAMEDIR``,
  (3) ``<RUSERA_ROOT>/eraTW4.981-261116-EAGLOV3`` for the known hosts.
"""
from __future__ import annotations

import hashlib
import json
import os
import sys
from pathlib import Path
from typing import Any

EXIT_OK = 0
EXIT_FAIL = 1
EXIT_USAGE = 2
EXIT_BLOCKED = 3

THIS = Path(__file__).resolve()
RUSERA_ANDROID = THIS.parents[2]            # <checkout>/workspace-android
POINTER_PATH = RUSERA_ANDROID / "fixtures" / "kernel-m0" / "real-erbc" / "pointer.json"


class BlockedError(Exception):
    """A required oracle artifact is missing/unverifiable (maps to exit 3)."""


def repo_root() -> Path:
    return RUSERA_ANDROID


def _sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(4 * 1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def load_pointer() -> dict[str, Any]:
    if not POINTER_PATH.is_file():
        raise BlockedError(f"real-erbc pointer missing: {POINTER_PATH}")
    try:
        obj = json.loads(POINTER_PATH.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        raise BlockedError(f"real-erbc pointer unreadable: {POINTER_PATH}: {exc}") from exc
    if obj.get("schema") != "kernel-real-erbc-pointer/v1":
        raise BlockedError(f"real-erbc pointer schema mismatch: {POINTER_PATH}")
    return obj


def resolve_real_erbc_dir(cli_value: str | None = None) -> Path:
    if cli_value:
        return Path(cli_value).expanduser().resolve()
    env = os.environ.get("RUSERA_REAL_ERBC_DIR")
    if env:
        return Path(env).expanduser().resolve()
    return Path(load_pointer()["default_dir"]).resolve()


# manifest.txt 只记录重建路径文本/编译器指纹，允许在显式开关下漂移；
# 三件语义主产物（字节码 + 元数据 + 语句索引）任何漂移都拒绝，开关不覆盖它们。
MANIFEST_ARTIFACT = "manifest.txt"
PRIMARY_ERBC_ARTIFACTS = ("program.erbc", "program.meta", "program.stmt.idx")


def verify_real_erbc(
    cli_value: str | None = None,
    check_sha256: bool = True,
    allow_manifest_drift: bool = False,
) -> dict[str, Any]:
    """Verify the four-piece; return {dir, artifacts, manifest_drift, warnings}.

    Raises BlockedError on the first missing/unreadable/digest-mismatched artifact.

    ``allow_manifest_drift`` only relaxes ``manifest.txt`` bytes/sha equality, and
    only after the three primary artifacts (program.erbc / program.meta /
    program.stmt.idx) have been verified strictly. A drifted manifest is recorded in
    ``result["artifacts"]["manifest.txt"]["drifted"]`` and appended to
    ``result["warnings"]``; the caller must print those warnings. pointer.json and
    fixtures are never modified by this function.
    """
    pointer = load_pointer()
    directory = resolve_real_erbc_dir(cli_value)
    if not directory.is_dir():
        raise BlockedError(f"real erbc dir missing: {directory} (--real-erbc / RUSERA_REAL_ERBC_DIR)")
    expected: dict[str, dict[str, Any]] = pointer["artifacts"]
    result: dict[str, Any] = {"dir": str(directory), "artifacts": {}, "manifest_drift": False, "warnings": []}

    def _check_one(name: str, *, allow_drift: bool) -> None:
        spec = expected.get(name)
        if spec is None:
            raise BlockedError(f"real erbc pointer missing artifact spec: {name}")
        p = directory / name
        if not p.is_file():
            raise BlockedError(f"real erbc artifact missing: {p}")
        size = p.stat().st_size
        sha = _sha256(p) if check_sha256 else ""
        size_ok = size == int(spec["bytes"])
        sha_ok = (not check_sha256) or sha == spec["sha256"]
        if size_ok and sha_ok:
            result["artifacts"][name] = {
                "path": str(p),
                "bytes": size,
                "sha256": sha or str(spec["sha256"]),
            }
            return
        if allow_drift and name == MANIFEST_ARTIFACT:
            # 调用顺序保证三件主产物已严格通过；此处仅 manifest 路径文本漂移。
            result["manifest_drift"] = True
            warning = (
                f"manifest-only drift allowed by --allow-manifest-drift: {p} "
                f"bytes={size} expected={spec['bytes']} sha256={sha or '(unchecked)'} "
                f"expected_sha256={spec['sha256']}; program.erbc/program.meta/program.stmt.idx "
                "match pointer byte-for-byte; manifest.txt is build-path/fingerprint metadata only"
            )
            result["warnings"].append(warning)
            result["artifacts"][name] = {
                "path": str(p),
                "bytes": size,
                "sha256": sha or str(spec["sha256"]),
                "expected_bytes": int(spec["bytes"]),
                "expected_sha256": str(spec["sha256"]),
                "drifted": True,
            }
            return
        mismatch = "size" if not size_ok else "sha256"
        hint = " (decoy erbc.v1/erbc.v1? point --real-erbc at the outer erbc.v1 dir)" if not size_ok else ""
        raise BlockedError(
            f"real erbc artifact {mismatch} mismatch: {p} bytes={size} expected={spec['bytes']} "
            f"sha256={sha} expected={spec['sha256']}{hint}"
        )

    # 先严格校验三件语义主产物；任何不符都拒绝，豁免不覆盖它们。
    for name in PRIMARY_ERBC_ARTIFACTS:
        _check_one(name, allow_drift=False)
    # manifest 最后校验：仅在显式开关下放行纯路径文本漂移。
    if MANIFEST_ARTIFACT in expected:
        _check_one(MANIFEST_ARTIFACT, allow_drift=allow_manifest_drift)
    return result


def resolve_game_root(cli_value: str | None = None) -> Path:
    candidates: list[Path] = []
    if cli_value:
        candidates.append(Path(cli_value).expanduser())
    if os.environ.get("RUSERA_GAMEDIR"):
        candidates.append(Path(os.environ["RUSERA_GAMEDIR"]).expanduser())
    candidates.append(Path(r"D:\work\workspace\eraTW4.981-261116-EAGLOV3"))
    candidates.append(Path(r"C:\work\workspace\eraTW4.981-261116-EAGLOV3"))
    for c in candidates:
        if c.is_dir():
            return c.resolve()
    raise BlockedError(
        "game root not found; set RUSERA_GAMEDIR or pass --game (tried: "
        + ", ".join(str(c) for c in candidates)
        + ")"
    )


def vmdbg_lib_dir() -> Path:
    return RUSERA_ANDROID / "tools" / "vmdbg" / "build" / "install" / "vmdbg" / "lib"


def require_vmdbg_lib() -> Path:
    lib = vmdbg_lib_dir()
    if not lib.is_dir():
        raise BlockedError(
            f"vmdbg installDist lib missing: {lib}; build first with "
            "`./gradlew --configure-on-demand :tools:vmdbg:installDist`"
        )
    if not any(lib.glob("core-vm-testkit*.jar")):
        raise BlockedError(f"core-vm-testkit jar missing in {lib}")
    if not any(lib.glob("vmdbg*.jar")) and not any(lib.glob("core-vm-*.jar")):
        raise BlockedError(f"vmdbg/core-vm jars missing in {lib}")
    return lib


def find_java() -> str:
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        exe = Path(java_home) / "bin" / ("java.exe" if os.name == "nt" else "java")
        if exe.is_file():
            return str(exe)
    return "java"


def report_blocked(exc: BlockedError) -> int:
    print(f"BLOCKED: {exc}", file=sys.stderr)
    print(f"BLOCKED: {exc}")
    return EXIT_BLOCKED
