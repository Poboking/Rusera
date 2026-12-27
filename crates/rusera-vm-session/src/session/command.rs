//! W16-L5：Session 存档/读档命令流。
//!
//! 把 `save_to_slot` / `load_from_slot` / `save_snapshot` / `restore_snapshot`
//! （含 `*_with_kernel`）收敛成可复用的 [`SessionCommand`] 枚举，宿主经
//! [`Session::handle_command`] 单入口驱动：
//!
//! - 宿主**无需手拆 kernel/host**：命令内部直接走会话内 `KernelExec` 的系统变量仓储、
//!   625 槽 SFMT RNG 与 `HostBundle` RNG；
//! - 命令流与状态机同生命周期：写档不改会话状态/等待态；读槽仅 apply 变量面；
//!   快照恢复在门控/apply 成功后统一收尾（标量、双 RNG、配置、等待状态机、事件）；
//! - 所有失败走 [`SessionSaveError`]（槽位缺失/版本门控/编码/IO/快照信封），
//!   不 panic、不 Poison；门控失败不写 store、不改会话状态。
//!
//! 语义边界：
//! - `SaveToSlot`/`LoadFromSlot` = 游戏存档字节（`saveNN.sav`）经 [`SavePort`] 落盘，
//!   只覆盖 `VariableStore` 变量面（SaveBridge 抓取/apply）；会话标量与活 RNG 不在
//!   `.sav` 容器内（原版 RNG 经 `DUMPRAND → RANDDATA` 全局变量入档，本 Rust 端口由
//!   快照信封额外承载活 SFMT 状态）。
//! - `SaveSnapshot`/`RestoreSnapshot` = 会话快照信封（槽位字节 + 双 RNG + 配置副本 +
//!   `total_executed`/`console_cursor`/`state`/`wait`/`finished_value`/时钟标量），
//!   用于同进程回合往返与恢复。跨进程读档的权威配置源仍是宿主重新装载的 `emuera.config`
//!   （见 [`crate::session::save_api`] 模块文档）。

use std::path::Path;

use rusera_vm_exec::FlatStmtSource;
use rusera_vm_ports::save::SavePort;
use rusera_vm_save::bridge::{BridgeOptions, SaveMeta};
use rusera_vm_save::text::TextReadOptions;
use rusera_vm_save::{GameBaseData, SlotBackup, SlotLoadOutcome};

use super::save_api::{SessionSaveError, SessionSlotSaveOutcome, SessionSnapshotRestore};
use super::{Session, SessionEvent};

/// 一次存档/读档命令（端口与备份能力以借用传入，命令本身不持有 IO 资源）。
pub enum SessionCommand<'a> {
    /// 写一个 Normal 存档槽位（SaveBridge 抓取 → 编码 → 备份轮转 → 端口落盘）。
    SaveToSlot {
        slot: i32,
        port: &'a mut dyn SavePort,
        backup: Option<&'a mut dyn SlotBackup>,
        game_base: GameBaseData,
        meta: SaveMeta,
        options: BridgeOptions,
        compress: bool,
    },
    /// 读一个 Normal 存档槽位并 apply 进系统变量仓储（门控在 apply 之前，失败不写 store）。
    ///
    /// 旧三字段命令流：文本读侧段集固定 `None`（save crate 默认 Classic6）。
    /// ffi/wire 旧构造点零改动；需显式段集（如 PC 4.981 Float9）走
    /// [`SessionCommand::LoadFromSlotWithTextOptions`]。
    LoadFromSlot {
        slot: i32,
        port: &'a mut dyn SavePort,
        game_base: GameBaseData,
    },
    /// 读 Normal 槽位并显式携带文本读侧段集（W28-L4 r19）。
    ///
    /// 与 [`SessionCommand::LoadFromSlot`] 共用同一 `load_from_slot_with_kernel`
    /// 原语，仅多一个 `text_read_options`（`None` = save crate 默认 Classic6）。
    /// 作为 l1/wire `OP_SESSION_LOAD_SLOT` 扩展的复用接缝；本轮不改 wire/ffi 序列化。
    LoadFromSlotWithTextOptions {
        slot: i32,
        port: &'a mut dyn SavePort,
        game_base: GameBaseData,
        text_read_options: Option<TextReadOptions>,
    },
    /// 写会话快照到文件（槽位字节 + 双 RNG + 配置 + 会话标量信封）。
    SaveSnapshot {
        path: &'a Path,
        slot: i32,
        port: &'a mut dyn SavePort,
        backup: Option<&'a mut dyn SlotBackup>,
        game_base: GameBaseData,
        meta: SaveMeta,
        options: BridgeOptions,
        compress: bool,
    },
    /// 从快照文件恢复会话（槽位门控 apply + 双 RNG + 配置 + 状态/等待收尾）。
    RestoreSnapshot {
        path: &'a Path,
        slot: i32,
        port: &'a mut dyn SavePort,
        game_base: GameBaseData,
    },
}

impl std::fmt::Debug for SessionCommand<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionCommand::SaveToSlot { slot, .. } => f
                .debug_struct("SaveToSlot")
                .field("slot", slot)
                .finish_non_exhaustive(),
            SessionCommand::LoadFromSlot { slot, .. } => f
                .debug_struct("LoadFromSlot")
                .field("slot", slot)
                .finish_non_exhaustive(),
            SessionCommand::LoadFromSlotWithTextOptions { slot, .. } => f
                .debug_struct("LoadFromSlotWithTextOptions")
                .field("slot", slot)
                .finish_non_exhaustive(),
            SessionCommand::SaveSnapshot { slot, path, .. } => f
                .debug_struct("SaveSnapshot")
                .field("slot", slot)
                .field("path", &path.display())
                .finish_non_exhaustive(),
            SessionCommand::RestoreSnapshot { slot, path, .. } => f
                .debug_struct("RestoreSnapshot")
                .field("slot", slot)
                .field("path", &path.display())
                .finish_non_exhaustive(),
        }
    }
}

/// 命令执行结果（与命令变体一一对应，供宿主按变体取结构化回执）。
#[derive(Clone, Debug)]
pub enum SessionCommandOutcome {
    /// 槽位写档结果（字节数/备份路径/写档瞬间 Kernel RNG）。
    SlotSaved(SessionSlotSaveOutcome),
    /// 槽位读档结果（apply 报告 + 档头 UniqueCode/版本）。
    SlotLoaded(SlotLoadOutcome),
    /// 快照写盘字节数。
    SnapshotSaved(u64),
    /// 快照恢复结果（apply 报告 + 恢复的状态/等待）。
    SnapshotRestored(SessionSnapshotRestore),
}

impl<S: FlatStmtSource> Session<S> {
    /// 驱动一次存档/读档命令。
    ///
    /// 成功后向会话事件队列追加对应 [`SessionEvent`]（`take_events` 可取走）；
    /// 失败返回 [`SessionSaveError`]，会话不进入 Poison 状态，后续 `tick` 照常可用。
    pub fn handle_command(
        &mut self,
        command: SessionCommand<'_>,
    ) -> Result<SessionCommandOutcome, SessionSaveError> {
        match command {
            SessionCommand::SaveToSlot {
                slot,
                port,
                backup,
                game_base,
                meta,
                options,
                compress,
            } => {
                let outcome = self.save_to_slot_with_kernel(
                    slot, port, backup, &game_base, meta, &options, compress,
                )?;
                self.events.push(SessionEvent::SlotSaved {
                    slot: outcome.slot,
                    bytes: outcome.bytes,
                    backup_path: outcome.backup_path.clone(),
                });
                Ok(SessionCommandOutcome::SlotSaved(outcome))
            }
            SessionCommand::LoadFromSlot {
                slot,
                port,
                game_base,
            } => {
                // 旧三字段命令流固定 None（save crate 默认 Classic6）；显式段集走
                // LoadFromSlotWithTextOptions（r19）。标题菜单链经 SessionSaveBinding 透传。
                let outcome = self.apply_slot_load(slot, port, &game_base, None)?;
                Ok(SessionCommandOutcome::SlotLoaded(outcome))
            }
            SessionCommand::LoadFromSlotWithTextOptions {
                slot,
                port,
                game_base,
                text_read_options,
            } => {
                let outcome = self.apply_slot_load(slot, port, &game_base, text_read_options)?;
                Ok(SessionCommandOutcome::SlotLoaded(outcome))
            }
            SessionCommand::SaveSnapshot {
                path,
                slot,
                port,
                backup,
                game_base,
                meta,
                options,
                compress,
            } => {
                let bytes = self.save_snapshot_with_kernel(
                    path, slot, port, backup, &game_base, meta, &options, compress,
                )?;
                self.events.push(SessionEvent::SnapshotSaved {
                    slot,
                    path: path.display().to_string(),
                    bytes,
                });
                Ok(SessionCommandOutcome::SnapshotSaved(bytes))
            }
            SessionCommand::RestoreSnapshot {
                path,
                slot,
                port,
                game_base,
            } => {
                // SnapshotRestored 事件由 restore_snapshot_with_kernel →
                // finish_snapshot_restore 统一发出（trait/kernel 两条恢复路径都覆盖），
                // 命令层不重复推送。
                let outcome = self.restore_snapshot_with_kernel(path, slot, port, &game_base)?;
                Ok(SessionCommandOutcome::SnapshotRestored(outcome))
            }
        }
    }
}
