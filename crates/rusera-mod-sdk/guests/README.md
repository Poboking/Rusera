# 第一方 WASM guest 示例与夹具重建

`rusera-mod-sdk/guests/` 下两个 cdylib guest 用于验证 SDK 与宿主 ABI 的端到端契约；
编译产物复制到 `rusera-mod-wasm/tests/fixtures/` 作为 e2e 夹具（不依赖构建时工具链）。

## 前置

```pwsh
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
rustup target add wasm32-unknown-unknown   # 只需一次
```

## hello-guest（v1 / v2 两个夹具）

```pwsh
# state schema 1（默认）
cargo build --release --manifest-path .\hello-guest\Cargo.toml --target wasm32-unknown-unknown
# state schema 2（--features state-v2；独立 target-dir 避免覆盖 v1）
cargo build --release --manifest-path .\hello-guest\Cargo.toml --target wasm32-unknown-unknown `
    --features state-v2 --target-dir .\hello-guest\target-v2
```

- `hello_guest.wasm` → `rusera-mod-wasm/tests/fixtures/hello_guest.wasm`（v1，`hello-guest ready (v1)`，schema 1）
- `hello_guest_v2.wasm` → `rusera-mod-wasm/tests/fixtures/hello_guest_v2.wasm`（v2，`hello-guest ready (v2)`，schema 2；init 行不同以便断言新代际已生效）

## probe-guest

```pwsh
cargo build --release --manifest-path .\probe-guest\Cargo.toml --target wasm32-unknown-unknown
```

- `probe_guest.wasm` → `rusera-mod-wasm/tests/fixtures/probe_guest.wasm`

> 说明：构建开关（`opt-level = "s"`、`lto`、`panic = "abort"`、`strip`、`codegen-units = 1`）
> 写在各 guest 的 `Cargo.toml` 的 `[profile.release]` 里；本目录不是 workspace 成员（各自
> 是独立 `[workspace]`），因此可单独交叉编译，不污染主 workspace 的 target。

## 夹具哈希（2026-12-19 重建）

| 文件 | 字节 | SHA-256 前 16 位 |
|---|---|---|
| hello_guest.wasm | 24840 | `B82E03EA16D3B1BB` |
| hello_guest_v2.wasm | 24846 | `935A8D5B6D9D4B5C` |
| probe_guest.wasm | 20254 | `3783AD74F6C534D0` |

改动 SDK 的 ABI/编码/宏后必须重建这三个夹具并重跑 e2e。
