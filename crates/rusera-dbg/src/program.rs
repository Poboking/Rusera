//! 已装载程序 + 函数表（供 session / sweep / ledger 共用）。
//!
//! 只打开一次 `rusera-vm-ir::ProgramImage`，再从同一映像 eager 适配出
//! `rusera-vm-runtime::AdaptedImage`。函数表取 IR 的 `functions`（含位置/flags），
//! FnId 用 `resolve_function(key)` 对齐；会话与 sweep 共用 `Arc<AdaptedImage>`，不深拷贝。
//!
//! 调试器在装载后要为**全部**函数建立 pc→owner 表并统计语句/标记，因此这里必须走 eager
//! 全量降级；运行期默认的懒降级镜像留给 exec/session 主链。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use rusera_vm_exec::{
    CallArgSpec, CallExprRec, ExprIdx, ExprRec, FlatStmtSource, FnId, ForRec, Form, FormIdx,
    FormPiece, FuncMeta, ParamDefault, ParamSlot, SetArrayRec, Site, StmtIdx, SwitchCase, VarDims,
    WaitSpec,
};
use rusera_vm_ir::{LoadOptions, ProgramImage};
use rusera_vm_runtime::AdaptedImage;

#[derive(Debug)]
pub enum DbgError {
    Msg(String),
}

impl std::fmt::Display for DbgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DbgError::Msg(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for DbgError {}

impl From<String> for DbgError {
    fn from(s: String) -> Self {
        DbgError::Msg(s)
    }
}

/// 函数表条目（调试面用的精简视图）。
#[derive(Clone, Debug)]
pub struct DbgFunction {
    /// 运行时 FnId（resolve_function 结果；-1 表示没解析到）。
    pub fid: i64,
    /// metadata.functions 原下标。
    pub index: u32,
    pub key: String,
    pub name: String,
    pub flags: u32,
    pub position: String,
    /// 语句区间 [entry, end)（来自 stmt.idx / FuncMeta）。
    pub entry: u32,
    pub end: u32,
    pub arg_int: u32,
    pub arg_str: u32,
}

impl DbgFunction {
    pub fn is_event(&self) -> bool {
        self.flags & 1 != 0
    }
    pub fn is_method(&self) -> bool {
        self.flags & 2 != 0
    }
}

/// 已装载的程序影像（元数据 + 语句源）。
pub struct Program {
    pub dir: std::path::PathBuf,
    /// 只读共享映像。克隆 `Program`/建会话只增引用计数，不复制 FlatImage。
    pub image: Arc<AdaptedImage>,
    pub functions: Vec<DbgFunction>,
    /// FnId → functions 下标；调用栈/按 fid 找函数走 O(1)，避免长表线性扫描。
    fid_index: HashMap<i64, usize>,
}

/// `KernelExec` 需要拥有 `FlatStmtSource`；本 crate 不能为外部 `Arc` 实现外部 trait，
/// 故用本地新类型承接共享所有权并零拷贝转发。
#[derive(Clone)]
pub struct SharedImage(pub Arc<AdaptedImage>);

impl SharedImage {
    pub fn shared(&self) -> &Arc<AdaptedImage> {
        &self.0
    }
}

impl FlatStmtSource for SharedImage {
    fn stmt_count(&self) -> u32 { self.0.stmt_count() }
    fn function_count(&self) -> u32 { self.0.function_count() }
    fn expr_count(&self) -> u32 { self.0.expr_count() }
    fn form_count(&self) -> u32 { self.0.form_count() }
    fn op(&self, pc: StmtIdx) -> u8 { self.0.op(pc) }
    fn site(&self, pc: StmtIdx) -> Site { self.0.site(pc) }
    fn call_typed_site(&self, pc: StmtIdx) -> Option<(rusera_vm_exec::FnId, u32, u16, u32, bool)> { self.0.call_typed_site(pc) }
    fn html_print_site(&self, pc: StmtIdx) -> Option<(ExprIdx, u8)> { self.0.html_print_site(pc) }
    fn assign_site(&self, pc: StmtIdx) -> Option<(rusera_vm_exec::VarRef, ExprIdx)> { self.0.assign_site(pc) }
    fn jump_target_site(&self, pc: StmtIdx) -> Option<StmtIdx> { self.0.jump_target_site(pc) }
    fn jump_if_false_site(&self, pc: StmtIdx) -> Option<(ExprIdx, StmtIdx)> { self.0.jump_if_false_site(pc) }
    fn w21l4_args(&self, start: u32, len: u8) -> &[ExprIdx] { self.0.w21l4_args(start, len) }
    fn expr(&self, e: ExprIdx) -> ExprRec { self.0.expr(e) }
    fn expr_const(&self, idx: u32) -> i64 { self.0.expr_const(idx) }
    fn expr_const_count(&self) -> u32 { self.0.expr_const_count() }
    fn expr_str(&self, idx: u32) -> u32 { self.0.expr_str(idx) }
    fn expr_str_count(&self) -> u32 { self.0.expr_str_count() }
    fn form(&self, f: FormIdx) -> Form { self.0.form(f) }
    fn form_piece(&self, idx: u32) -> FormPiece { self.0.form_piece(idx) }
    fn expr_pool(&self, f: FormIdx) -> &[ExprIdx] { self.0.expr_pool(f) }
    fn form_piece_count(&self, f: FormIdx) -> u32 { self.0.form_piece_count(f) }
    fn string(&self, id: u32) -> &[u16] { self.0.string(id) }
    fn string_count(&self) -> u32 { self.0.string_count() }
    fn resolve_function(&self, name: &str) -> Option<FnId> { self.0.resolve_function(name) }
    fn func(&self, id: FnId) -> &FuncMeta { self.0.func(id) }
    fn func_local_float(&self, fn_id: FnId) -> u32 { self.0.func_local_float(fn_id) }
    fn global_counts(&self) -> (u32, u32) { self.0.global_counts() }
    fn global_int_init(&self) -> &[(u32, i64)] { self.0.global_int_init() }
    fn global_str_init(&self) -> &[(u32, String)] { self.0.global_str_init() }
    fn global_real_count(&self) -> u32 { self.0.global_real_count() }
    fn global_real_init(&self) -> &[(u32, f64)] { self.0.global_real_init() }
    fn global_static_int_reset_slots(&self) -> &[(u32, u32)] { self.0.global_static_int_reset_slots() }
    fn global_static_int_reset_defaults(&self) -> &[(u32, i64)] { self.0.global_static_int_reset_defaults() }
    fn global_static_str_reset_slots(&self) -> &[(u32, u32)] { self.0.global_static_str_reset_slots() }
    fn global_static_str_reset_defaults(&self) -> &[(u32, String)] { self.0.global_static_str_reset_defaults() }
    fn savevar_name_count(&self) -> usize { self.0.savevar_name_count() }
    fn savevar_name(&self, idx: u32) -> Option<&str> { self.0.savevar_name(idx) }
    fn stmt_source_line(&self, stmt: StmtIdx) -> Option<i32> { self.0.stmt_source_line(stmt) }
    fn set_array_rec(&self, rec: u32) -> Option<SetArrayRec> { self.0.set_array_rec(rec) }
    fn set_array_val(&self, idx: u32) -> Option<ExprIdx> { self.0.set_array_val(idx) }
    fn split_rec(&self, rec: u32) -> Option<rusera_vm_exec::SplitRec> { self.0.split_rec(rec) }
    fn varset_rec(&self, rec: u32) -> Option<rusera_vm_exec::VarSetRec> { self.0.varset_rec(rec) }
    fn var_dims(&self, name: &str, fn_id: u32) -> Option<VarDims> { self.0.var_dims(name, fn_id) }
    fn private_int_init(&self, fn_id: FnId) -> &[(u32, i64)] { self.0.private_int_init(fn_id) }
    fn private_str_init(&self, fn_id: FnId) -> &[(u32, String)] { self.0.private_str_init(fn_id) }
    fn private_const_locals(&self, fn_id: FnId) -> &[(u32, u32, bool)] { self.0.private_const_locals(fn_id) }
    fn named_user_var(&self, name: &str, fn_id: u32) -> rusera_vm_exec::NamedVarLookup { self.0.named_user_var(name, fn_id) }
    fn var_meta_at(&self, fn_id: u32, vr: rusera_vm_exec::VarRef) -> Option<rusera_vm_exec::NamedVar> { self.0.var_meta_at(fn_id, vr) }
    fn var_name_at(&self, fn_id: u32, vr: rusera_vm_exec::VarRef) -> Option<String> { self.0.var_name_at(fn_id, vr) }
    fn getvar_result_slots(&self) -> u32 { self.0.getvar_result_slots() }
    fn getvar_count_base(&self) -> u32 { self.0.getvar_count_base() }
    fn getvar_count_slots(&self) -> u32 { self.0.getvar_count_slots() }
    fn mapped_bytes(&self) -> u64 { self.0.mapped_bytes() }
    fn strings_bytes(&self) -> u64 { self.0.strings_bytes() }
    fn block_window_bytes(&self) -> u64 { self.0.block_window_bytes() }
    fn block_blocks(&self) -> u32 { self.0.block_blocks() }
    fn for_rec_count(&self) -> u32 { self.0.for_rec_count() }
    fn for_rec(&self, idx: u32) -> ForRec { self.0.for_rec(idx) }
    fn switch_case_count(&self) -> u32 { self.0.switch_case_count() }
    fn switch_case(&self, idx: u32) -> SwitchCase { self.0.switch_case(idx) }
    fn call_expr_count(&self) -> u32 { self.0.call_expr_count() }
    fn call_expr(&self, idx: u32) -> CallExprRec { self.0.call_expr(idx) }
    fn call_arg_count(&self) -> u32 { self.0.call_arg_count() }
    fn call_arg(&self, idx: u32) -> ExprIdx { self.0.call_arg(idx) }
    fn func_params(&self, fn_id: FnId) -> &[ParamSlot] { self.0.func_params(fn_id) }
    fn call_arg_spec_count(&self) -> u32 { self.0.call_arg_spec_count() }
    fn call_arg_spec(&self, idx: u32) -> CallArgSpec { self.0.call_arg_spec(idx) }
    fn func_param_defaults(&self, fn_id: FnId) -> &[Option<ParamDefault>] { self.0.func_param_defaults(fn_id) }
    fn gap_info(&self, stmt: StmtIdx) -> Option<(u32, &str)> { self.0.gap_info(stmt) }
    fn gap_class(&self, stmt: StmtIdx) -> Option<rusera_vm_exec::GapNeutral> { self.0.gap_class(stmt) }
    fn stmt_erbc_pc(&self, stmt: StmtIdx) -> Option<u32> { self.0.stmt_erbc_pc(stmt) }
    fn form_expr_piece(&self, idx: u32) -> Option<rusera_vm_exec::FormExprPiece> { self.0.form_expr_piece(idx) }
    fn wait_spec(&self, pc: StmtIdx) -> Option<WaitSpec> { self.0.wait_spec(pc) }
    fn data_section(&self, pc: StmtIdx) -> Option<&[Vec<rusera_vm_exec::DataItem>]> { self.0.data_section(pc) }
    fn dyn_var(&self, idx: u32) -> Option<rusera_vm_exec::DynVarRec> { self.0.dyn_var(idx) }
    fn dyn_var_arg(&self, idx: u32) -> Option<ExprIdx> { self.0.dyn_var_arg(idx) }
    fn dyn_var_dim(&self, idx: u32) -> Option<u32> { self.0.dyn_var_dim(idx) }
    fn keyword_var(&self, name: &str, fn_id: u32) -> rusera_vm_exec::KeywordVarLookup { self.0.keyword_var(name, fn_id) }
    fn keyword_var_decls(&self) -> Vec<rusera_vm_exec::KeywordVarMeta> { self.0.keyword_var_decls() }
    fn expr_var_ref(&self, e: ExprIdx, fn_id: u32) -> Option<rusera_vm_exec::ExprVarRef> { self.0.expr_var_ref(e, fn_id) }
    fn w21_l5_unbound_ref_name(&self, fn_id: u32, stmt: StmtIdx) -> Option<String> { self.0.w21_l5_unbound_ref_name(fn_id, stmt) }
    fn prepare_function(&mut self, _fn_id: FnId) -> Result<(), rusera_vm_exec::PrepareError> { Ok(()) }
    fn is_lazy_image(&self) -> bool { self.0.is_lazy_image() }
}

impl Program {
    /// 从 erbc-out 等输出目录装载（目录内需有 program.erbc / program.meta / program.stmt.idx）。
    pub fn open(dir: &Path) -> Result<Self, DbgError> {
        let opts = LoadOptions::default();
        let ir = ProgramImage::open(
            &dir.join("program.erbc"),
            &dir.join("program.meta"),
            &dir.join(rusera_vm_ir::stmtidx::FILE_NAME),
            &opts,
        )
        .map_err(|e| DbgError::Msg(format!("加载 ProgramImage 失败 {}: {e}", dir.display())))?;
        let image = Arc::new(
            AdaptedImage::from_image_eager(&ir)
                .map_err(|e| DbgError::Msg(format!("适配 AdaptedImage 失败 {}: {e}", dir.display())))?,
        );
        let meta = ir.meta();
        let mut functions = Vec::with_capacity(meta.functions.len());
        for m in &meta.functions {
            let fid = image.resolve_function(&m.key).map(|i| i as i64).unwrap_or(-1);
            // entry/end 从运行时 FuncMeta 取（与执行用的 FuncMeta 对齐）。
            let (entry, end, arg_int, arg_str) = if fid >= 0 {
                let fm = image.func(fid as FnId);
                (fm.entry, fm.end, fm.arg_int, fm.arg_str)
            } else {
                (0, 0, m.arg_int_count, m.arg_str_count)
            };
            functions.push(DbgFunction {
                fid,
                index: m.index,
                key: m.key.to_string(),
                name: m.name.to_string(),
                flags: m.flags,
                position: m.position.clone(),
                entry,
                end,
                arg_int,
                arg_str,
            });
        }
        let mut fid_index = HashMap::with_capacity(functions.len());
        for (idx, f) in functions.iter().enumerate() {
            if f.fid >= 0 {
                fid_index.entry(f.fid).or_insert(idx);
            }
        }
        Ok(Program {
            dir: dir.to_path_buf(),
            image,
            functions,
            fid_index,
        })
    }

    /// 按 FnId 找调试函数表条目。
    pub fn find_by_fid(&self, fid: i64) -> Option<&DbgFunction> {
        self.fid_index.get(&fid).and_then(|&i| self.functions.get(i))
    }

    /// 按 pc 归属的语句区间找函数（取区间包含 pc 者；不想扫表时可缓存）。
    pub fn find_by_pc(&self, pc: u32) -> Option<&DbgFunction> {
        self.functions
            .iter()
            .find(|f| f.fid >= 0 && pc >= f.entry && pc < f.end)
    }

    /// 程序语句总数。
    pub fn stmt_total(&self) -> u32 {
        self.image.stmt_count()
    }
}
