//! runtime 单元测试共享脚手架：唯一临时根创建/写文件/析构清理实现。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rusera_vm_ir::meta::{BootMeta, GlobalDim, PrivateDim};
use rusera_vm_ir::program::{ExprNode, FuncInfo, Inst, Program, Stmt, StmtPool};

static SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) struct TempRoot(PathBuf);

impl TempRoot {
    pub(crate) fn new(tag: &str) -> Self {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("rusera-runtime-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn write(&self, rel: &str, bytes: &[u8]) {
        let p = self.0.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, bytes).unwrap();
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// GETVAR/KEYWORD 合成夹具共享的 IR 程序收口：统一 Program 信封、常用语句池字符串和
/// 单入口函数表约定，领域 Step 仅负责填 nodes/stmts/functions/code。
pub(crate) fn fixture_program(
    nodes: Vec<ExprNode>,
    stmts: Vec<Stmt>,
    functions: Vec<FuncInfo<'static>>,
    code: Vec<Inst>,
) -> Program<'static> {
    Program {
        version: 1,
        strings: Vec::new(),
        constants: Vec::new(),
        exprs: None,
        stmts: Some(StmtPool {
            strings: vec!["ASSIGNMENT".into(), "STR_NULLABLE".into()],
            nodes,
            stmts,
        }),
        functions,
        entry_function: 0,
        global_slots: 0,
        code: code.into(),
        lines: None,
        call_args: Vec::new(),
    }
}

/// 合成夹具共享 BootMeta 收口：私有声明与全局声明透传，其余保持默认。
pub(crate) fn fixture_meta(private_dims: Vec<PrivateDim>, global_dims: Vec<GlobalDim>) -> BootMeta {
    BootMeta {
        private_dims,
        global_dims,
        ..BootMeta::default()
    }
}
