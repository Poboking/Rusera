# rusera-mod wire ABI v1 — WIT-IDL 等价契约（core wasm）

> 本文件是 ABI 的唯一契约文本（IDL 注释形态，**不参与编译**；宿主与 guest 只依赖 core wasm
> 线性内存 + 标量签名，不引入 component model / canonical ABI）。任何 ABI 变更必须同步
> `rusera-mod-sdk/src/abi.rs` 常量、`rusera-mod-wasm/src/runtime.rs` 的导入注册与校验、
> 本文件，并在 `ABI_VERSION` 上递增。

## 契约定位

- **唯一实现**：`rusera-mod-sdk/src/abi.rs`（常量）、`rusera-mod-sdk/src/wire.rs`（LE 编码）、
  `rusera-mod-wasm/src/runtime.rs`（宿主校验与审计）。
- **为什么不用 component model / wit-bindgen**：guest 端是 `cdylib` 编译产物（Android 宿主
  统一由 `wasmi` 加载），component model 需要 `wasm32-wasip1` + 组件封装工具链与运行时
  Component 支持；M5b 只要核心 wasm 的确定性 ABI，且要避免把组件模型依赖带进 APK。
  因此本文件用 WIT 式类型声明描述等价 wire 契约，签名一律为 core wasm 标量类型。
- **端序**：全部小端（LE）。**字符串**：`u16` 长度（字节）+ UTF-8 字节；**blob**：`u32`
  长度 + 字节。
- **错误码**（guest 返回，负数 = 失败）：`-1 ERR_DENIED`、`-2 ERR_INVALID_HANDLE`、
  `-3 ERR_STALE_HANDLE`、`-4 ERR_BAD_ARGS`、`-5 ERR_NOT_FOUND`、`-6 ERR_TOO_MANY_COMMANDS`。
  宿主导入返回同值的负数；guest SDK 映射为 `ModGuestError{code = -rc}`（正数）。
- **打包返回**：`i64`，非负 = 成功且 `lo32 = 指针, hi32 = 长度`（线性内存中的 guest 分配
  缓冲，由 `rusera_free` 释放；空返回 0）；负 = `-code`。

## 宿主模块 `rusera` 导入（host → guest）

```wit
package rusera:mod@1.0.0;

interface host {
  /// 写宿主日志。缺 log 能力时静默丢弃并记审计（不向 guest 报错）。
  /// level: 1=error 2=info 3=debug（透传）。
  host-log: func(level: u32, ptr: u32, len: u32);

  /// 提交一批 CommandBuffer 命令（wire 见下）。返回 0 或负错误码：
  /// -1 DENIED（缺能力，先整批校验），-4 BAD_ARGS（解码失败/越界），
  /// -6 TOO_MANY_COMMANDS（超过 manifest.limits.max_commands_per_flush）。
  host-emit-commands: func(ptr: u32, len: u32) -> s32;

  /// 打开句柄。kind 目前只支持 "var"（变量名）。成功返回 >0 的句柄 id；
  /// 失败返回负错误码（-1 DENIED 缺 handle.var 并记审计 / -4 BAD_ARGS
  /// kind 非 "var" 或名字为空或超长 / -5 NOT_FOUND 变量不存在）。
  /// 0 不是合法返回值。
  host-handle-open: func(kind-ptr: u32, kind-len: u32, name-ptr: u32, name-len: u32) -> s64;

  /// 句柄操作。op: 1=var_get（写 8 字节 LE 到 out，返回写入字节数 8），
  /// 2=var_set（输入 8 字节 LE 值）。返回 >=0 字节数或负错误码
  /// （-1/-2/-3/-4/-5）。缺能力按 op 对应的 var.read / var.write 记审计。
  host-handle-call: func(handle: s64, op: u32, in-ptr: u32, in-len: u32, out-ptr: u32, out-cap: u32) -> s32;
}
```

> 说明：`host-handle-open` 的线协议为 **>0 = 句柄 id，<0 = 负错误码**（与
> `host-handle-call` / `host-emit-commands` 同向）；guest SDK 的 `handle_open_var`
> 按 `rc > 0` 判成功（见 `rusera-mod-sdk/src/host.rs::handle_open_var` 与
> `runtime.rs::host_handle_open`）。

## guest 模块导出（guest → host）

```wit
interface guest {
  /// ABI 版本，必须 == 1。
  rusera-abi-version: func() -> u32;

  /// 内部状态 schema 版本（manifest.state_schema 必须一致；决定快照迁移链）。
  rusera-state-schema: func() -> u32;

  /// 分配 len 字节缓冲（zeroed），返回指针（u32）。len=0 时允许返回任意值，
  /// 宿主对空输入不调用 alloc/free。
  rusera-alloc: func(len: u32) -> u32;

  /// 释放 alloc 返回的缓冲。
  rusera-free: func(ptr: u32, len: u32);

  /// 初始化（在 restore 之前、装载阶段调用）。返回 0 或 -code。
  /// 期间的 CommandBuffer flush 走 host-emit-commands，但宿主暂存到 pending，
  /// 只有整个装载（init + restore + 命令应用）全成功后才原子替换旧实例。
  rusera-init: func() -> s32;

  /// 调用 hook。输入 wire：u16 name_len | name UTF-8 | payload。
  /// 返回打包输出（见“打包返回”）；负值为 -code。
  rusera-on-hook: func(in-ptr: u32, in-len: u32) -> s64;

  /// 导出 guest 内部状态快照（不透明负载，宿主只做版本/CRC/迁移，不解析内容）。
  rusera-snapshot: func() -> s64;

  /// 从快照负载恢复状态。返回 0 或 -code（如长度不符 ERR_BAD_ARGS）。
  rusera-restore: func(ptr: u32, len: u32) -> s32;

  /// 线性内存导出，名字必须为 "memory"。
  memory: memory;
}
```

## CommandBuffer wire（`host-emit-commands` 与快照负载之外）

```
commands ::= count:u32(LE) record*
record   ::= tag:u8 body
tag 1 LOG           : level:u8 str(message)               -- 需 log
tag 2 WRITE_CONSOLE : str(line)                           -- 需 console.write
tag 3 SET_VAR       : str(name) i64(value LE)             -- 需 var.write
tag 4 SCHEDULE      : u64(delay LE) str(event_name)       -- 需 schedule
tag 5 NOTIFY        : str(channel) blob(payload)          -- 需 notify
str  ::= len:u16(LE) utf8[len]            （≤ 65535 字节）
blob ::= len:u32(LE) bytes[len]           （≤ 256 KiB）
```

- `count ≤ min(16384, manifest.limits.max_commands_per_flush - pending)`，超限 →
  `ERR_TOO_MANY_COMMANDS`（`-6`）。
- 解码失败（截断、尾随字节、未知 tag、空必填字段、超长）→ `ERR_BAD_ARGS`（`-4`）。
- 整批原子：任一条缺能力 → 整批不落盘，记审计 `{mod_id, generation, action, capability}`
  （action=`cmd.log|cmd.console.write|cmd.var.write|cmd.schedule|cmd.notify`），返回
  `ERR_DENIED`（`-1`）。逐条能力检查按命令出现顺序，第一条缺失即拒。
- 宿主在 hook 正常返回后才应用 pending；hook 失败/trap 时 pending 被清空。

## 快照信封（宿主 `ModSnapshot::encode`，非 guest 负载）

```
magic: "RUSERASNAP" (9B) | format:u16(LE)=1 | state_schema:u16(LE) | id_len:u16(LE)
| id UTF-8 (≤128) | generation:u64(LE) | payload_len:u32(LE)
| payload (≤16 MiB) | crc32:u32(LE)  -- CRC32 覆盖前全部字节
```
- `payload` 是 guest 不透明字节；`state_schema` 决定迁移链（`SnapshotMigrator` 注册
  `from -> to` 单步，只许前进、步数上限 64、执行链供跨版本热替换）。
- 快照**不含 fuel / 内存配额 / 句柄表**：fuel 与内存是每次调用的硬配额，句柄表归世界，
  代际不匹配由 `ERR_STALE_HANDLE` 兜底。

## 版本规则

1. `ABI_VERSION` 改则所有 guest 必须重编，manifest `abi_version` 必须相等（否则装载期
   `ManifestError::UnsupportedAbi`）。
2. `state_schema` 是每个 guest 自己的内部状态版本；热替换时 schema 不同必须提供完整
   迁移链（否则 `SnapshotError::MissingMigration`，旧实例原样保留）。
3. 新增能力名必须追加到 `ABI_VERSION` 的白名单 `ALL_CAPABILITIES` 并更新本文件；
   未知能力名在 manifest 解析期即拒（`UnknownCapability`）。
