//! ERIM v1 只读解码器：`Cursor` 统一边界/字节序读取，按主段/扩展段 typed 阶段解析。
//! 所有截断返回 `truncated section`、长度乘法溢出返回 `size overflow`，格式错误文案保持原样。

use super::*;

struct Cursor<'a> {
    bytes: &'a [u8],
    off: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, off: 0 }
    }

    #[inline]
    fn remaining(&self) -> usize {
        self.bytes.len().saturating_sub(self.off)
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.off >= self.bytes.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.off.checked_add(n).ok_or_else(|| err("truncated section"))?;
        if end > self.bytes.len() {
            return Err(err("truncated section"));
        }
        let out = &self.bytes[self.off..end];
        self.off = end;
        Ok(out)
    }

    fn take_count(&mut self, count: usize, width: usize) -> Result<&'a [u8], String> {
        let n = count.checked_mul(width).ok_or_else(|| err("size overflow"))?;
        self.take(n)
    }

    /// 验证 `count * width` 字节仍在当前剩余载荷内，但不移动游标、不分配。
    /// 变长记录段在 `Vec::with_capacity(count)` 前必须先调用，防止伪造计数触发巨额预分配。
    fn ensure_count(&self, count: usize, width: usize) -> Result<(), String> {
        let n = count.checked_mul(width).ok_or_else(|| err("size overflow"))?;
        let end = self.off.checked_add(n).ok_or_else(|| err("truncated section"))?;
        if end > self.bytes.len() {
            return Err(err("truncated section"));
        }
        Ok(())
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn i64(&mut self) -> Result<i64, String> {
        let b = self.take(8)?;
        Ok(i64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }
}

#[inline]
fn le_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
#[inline]
fn le_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
#[inline]
fn le_i64(b: &[u8], o: usize) -> i64 {
    i64::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7]])
}

#[derive(Clone, Copy)]
struct Header {
    version: u16,
    stmt_count: usize,
    expr_count: usize,
    const_count: usize,
    str_id_count: usize,
    form_count: usize,
    piece_count: usize,
    string_count: usize,
    func_count: usize,
    globals_int: u32,
    globals_str: u32,
    block_blocks: u32,
}

fn read_header(cur: &mut Cursor<'_>) -> Result<Header, String> {
    if cur.take(4)? != IMAGE_MAGIC {
        return Err(err("bad magic"));
    }
    let version = cur.u16()?;
    if version != IMAGE_VERSION && version != IMAGE_VERSION_WIDE {
        return Err(err("unsupported version"));
    }
    if cur.u16()? != 0 {
        return Err(err("bad flags"));
    }
    let stmt_count = cur.u32()? as usize;
    let expr_count = cur.u32()? as usize;
    let const_count = cur.u32()? as usize;
    let str_id_count = cur.u32()? as usize;
    let form_count = cur.u32()? as usize;
    let piece_count = cur.u32()? as usize;
    let string_count = cur.u32()? as usize;
    let func_count = cur.u32()? as usize;
    let globals_int = cur.u32()?;
    let globals_str = cur.u32()?;
    let block_blocks = cur.u32()?;
    if cur.u32()? != 0 {
        return Err(err("bad reserved field"));
    }
    Ok(Header {
        version,
        stmt_count,
        expr_count,
        const_count,
        str_id_count,
        form_count,
        piece_count,
        string_count,
        func_count,
        globals_int,
        globals_str,
        block_blocks,
    })
}

fn read_sites(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<Site>, String> {
    let raw = cur.take_count(count, SITE_REC_BYTES)?;
    raw.chunks_exact(SITE_REC_BYTES)
        .map(|b| site_from_rec(b).ok_or_else(|| err("bad site record")))
        .collect()
}

fn read_exprs(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<ExprRec>, String> {
    let raw = cur.take_count(count, EXPR_REC_BYTES)?;
    let mut out = Vec::with_capacity(count);
    for b in raw.chunks_exact(EXPR_REC_BYTES) {
        let kind = b[0];
        if kind >= EXPR_KIND_COUNT {
            return Err(err("bad expr kind"));
        }
        out.push(ExprRec { kind, a: le_u32(b, 4), b: le_u32(b, 8) });
    }
    Ok(out)
}

fn read_i64s(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<i64>, String> {
    let raw = cur.take_count(count, 8)?;
    Ok(raw.chunks_exact(8).map(|b| le_i64(b, 0)).collect())
}

fn read_u32s(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<u32>, String> {
    let raw = cur.take_count(count, 4)?;
    Ok(raw.chunks_exact(4).map(|b| le_u32(b, 0)).collect())
}

fn read_forms(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<Form>, String> {
    let raw = cur.take_count(count, 12)?;
    Ok(raw.chunks_exact(12).map(|b| Form {
        template_str: le_u32(b, 0),
        piece_start: le_u32(b, 4),
        piece_len: le_u32(b, 8),
    }).collect())
}

fn read_pieces(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<FormPiece>, String> {
    let raw = cur.take_count(count, 8)?;
    raw.chunks_exact(8).map(FormPiece::decode_wire).collect()
}

fn read_utf16_raw(cur: &mut Cursor<'_>, len: usize) -> Result<Vec<u16>, String> {
    let raw = cur.take_count(len, 2)?;
    Ok(raw.chunks_exact(2).map(|b| le_u16(b, 0)).collect())
}

fn read_strings(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<Vec<u16>>, String> {
    // 每个字符串至少 4 字节长度头；先验证伪造计数再预分配。
    cur.ensure_count(count, 4)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let len = cur.u32()? as usize;
        out.push(read_utf16_raw(cur, len)?);
    }
    Ok(out)
}

fn read_expr_pools(cur: &mut Cursor<'_>, count: usize) -> Result<Vec<Vec<ExprIdx>>, String> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let len = cur.u32()? as usize;
        out.push(read_u32s(cur, len)?);
    }
    Ok(out)
}

fn read_funcs(
    cur: &mut Cursor<'_>,
    count: usize,
    stmt_count: usize,
    version: u16,
) -> Result<Vec<FuncMeta>, String> {
    // 每个函数至少有 40 字节固定头（其后还有变长体）；先验证计数再预分配。
    cur.ensure_count(count, FUNC_REC_BYTES)?;
    let wide = version == IMAGE_VERSION_WIDE;
    let mut funcs = Vec::with_capacity(count);
    for _ in 0..count {
        let raw = cur.take(FUNC_REC_BYTES)?;
        let mut h = [0u32; 10];
        for (j, slot) in h.iter_mut().enumerate() {
            *slot = le_u32(raw, j * 4);
        }
        let nlen = cur.u32()? as usize;
        let nu = read_utf16_raw(cur, nlen)?;
        let name = String::from_utf16(&nu).map_err(|_| err("invalid UTF-16 in function name"))?;
        let ilen = cur.u32()? as usize;
        let int_defaults = read_i64s(cur, ilen)?;
        let slen = cur.u32()? as usize;
        let str_defaults = read_u32s(cur, slen)?;
        // v1 全部保留字必须为 0；v2 必须带 WIDE 标记且尾部保留字为 0，拒绝混合/伪造头。
        if wide {
            if h[0] != WIDE_FUNC_TAG || h[9] != 0 {
                return Err(err("bad wide function header"));
            }
        } else if h[0] != 0 || h[6] != 0 || h[7] != 0 || h[8] != 0 || h[9] != 0 {
            return Err(err("bad reserved field in function header"));
        }
        // v1 把两个 u16 打包进同一字（高半=无后缀字段，低半=第二字段）：必须拆回。
        // v2 低 16 位仍在旧槽，高 16 位在 h[6..9]；按字段取对应半字后组合成 u32。
        let join = |packed: u32, hi: u32, high_half: bool| -> u32 {
            let lo16 = if high_half { packed & 0xFFFF } else { packed >> 16 };
            if !wide {
                return lo16;
            }
            let hi16 = if high_half { hi >> 16 } else { hi & 0xFFFF };
            lo16 | (hi16 << 16)
        };
        let f = FuncMeta {
            name,
            entry: h[1],
            end: h[2],
            local_int: join(h[3], h[6], false),
            local_str: join(h[3], h[6], true),
            arg_int: join(h[4], h[7], false),
            arg_str: join(h[4], h[7], true),
            int_required: join(h[5], h[8], false),
            str_required: join(h[5], h[8], true),
            int_defaults,
            str_defaults,
        };
        validate_func(&f, stmt_count as u32)?;
        funcs.push(f);
    }
    Ok(funcs)
}

#[derive(Default)]
struct Extensions {
    for_recs: Vec<ForRec>,
    switch_cases: Vec<SwitchCase>,
    call_exprs: Vec<CallExprRec>,
    call_args: Vec<ExprIdx>,
    func_params: Vec<Vec<ParamSlot>>,
    call_arg_specs: Vec<CallArgSpec>,
    func_param_defaults: Vec<Vec<Option<ParamDefault>>>,
    global_int_init: Vec<(u32, i64)>,
    global_str_init: Vec<(u32, String)>,
    func_local_int_init: Vec<(u32, u32, i64)>,
    func_local_str_init: Vec<(u32, u32, u32)>,
    split_recs: Vec<SplitRec>,
    set_array_recs: Vec<SetArrayRec>,
    set_array_vals: Vec<ExprIdx>,
    form_expr_pieces: Vec<FormExprPiece>,
    dyn_vars: Vec<DynVarRec>,
    dyn_var_args: Vec<ExprIdx>,
    dyn_var_dims: Vec<u32>,
    varset_recs: Vec<VarSetRec>,
}

fn read_for_recs(cur: &mut Cursor<'_>) -> Result<Vec<ForRec>, String> {
    let count = cur.u32()? as usize;
    let raw = cur.take_count(count, EXT_FOR_BYTES)?;
    let mut out = Vec::with_capacity(count);
    for b in raw.chunks_exact(EXT_FOR_BYTES) {
        let var = if b[0] == u8::MAX {
            None
        } else {
            Some(VarRef::from_parts(b[0], le_u32(b, 4)).ok_or_else(|| err("bad for var kind"))?)
        };
        out.push(ForRec {
            var,
            start: le_u32(b, 8),
            end: le_u32(b, 12),
            step: le_u32(b, 16),
            body: le_u32(b, 20),
            next_pc: le_u32(b, 24),
        });
    }
    Ok(out)
}

fn read_switch_cases(cur: &mut Cursor<'_>) -> Result<Vec<SwitchCase>, String> {
    let count = cur.u32()? as usize;
    let raw = cur.take_count(count, EXT_CASE_BYTES)?;
    Ok(raw.chunks_exact(EXT_CASE_BYTES).map(|b| SwitchCase {
        kind: b[0],
        a: le_i64(b, 4),
        b: le_i64(b, 12),
        target: le_u32(b, 20),
    }).collect())
}

fn read_call_tables(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let count = cur.u32()? as usize;
    let raw = cur.take_count(count, EXT_CALL_BYTES)?;
    ext.call_exprs.reserve(count);
    for b in raw.chunks_exact(EXT_CALL_BYTES) {
        ext.call_exprs.push(CallExprRec {
            name: le_u32(b, 0),
            arg_start: le_u32(b, 4),
            arg_len: le_u32(b, 8),
        });
    }
    let total = cur.u32()? as usize;
    ext.call_args = read_u32s(cur, total)?;
    Ok(())
}

fn read_param_tables(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let func_total = cur.u32()? as usize;
    for _ in 0..func_total {
        let plen = cur.u32()? as usize;
        let raw = cur.take_count(plen, 12)?;
        let mut params = Vec::with_capacity(plen);
        for rec in raw.chunks_exact(12) {
            let idx = le_u32(rec, 4);
            let target = match rec[0] {
                0 => ParamTarget::ArgInt(idx),
                1 => ParamTarget::ArgStr(idx),
                2 => ParamTarget::Var(
                    VarRef::from_parts(rec[1], idx).ok_or_else(|| err("bad param target var kind"))?,
                ),
                _ => return Err(err("bad param target kind")),
            };
            params.push(ParamSlot {
                target,
                is_str: rec[8] != 0,
                is_ref: rec[9] != 0,
                ref_scalar: false,
            });
        }
        ext.func_params.push(params);
    }
    let spec_total = cur.u32()? as usize;
    let raw = cur.take_count(spec_total, 8)?;
    for b in raw.chunks_exact(8) {
        ext.call_arg_specs.push(CallArgSpec { expr: le_u32(b, 0), present: b[4] != 0 });
    }
    Ok(())
}

fn read_param_defaults(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let fn_total = cur.u32()? as usize;
    for _ in 0..fn_total {
        let dlen = cur.u32()? as usize;
        let mut defs = Vec::with_capacity(dlen.min(1 << 16));
        for _ in 0..dlen {
            match cur.u8()? {
                0 => defs.push(None),
                1 => defs.push(Some(ParamDefault::Int(cur.i64()?))),
                2 => defs.push(Some(ParamDefault::Str(cur.u32()?))),
                _ => return Err(err("bad param default kind")),
            }
        }
        ext.func_param_defaults.push(defs);
    }
    Ok(())
}

fn read_global_inits(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let int_total = cur.u32()? as usize;
    let raw = cur.take_count(int_total, 12)?;
    for b in raw.chunks_exact(12) {
        ext.global_int_init.push((le_u32(b, 0), le_i64(b, 4)));
    }
    let str_total = cur.u32()? as usize;
    for _ in 0..str_total {
        let idx = cur.u32()?;
        let ulen = cur.u32()? as usize;
        let units = read_utf16_raw(cur, ulen)?;
        let text = String::from_utf16(&units)
            .map_err(|_| err("invalid UTF-16 in global string initializer"))?;
        ext.global_str_init.push((idx, text));
    }
    Ok(())
}

fn read_set_arrays(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let rec_total = cur.u32()? as usize;
    let raw = cur.take_count(rec_total, 20)?;
    for b in raw.chunks_exact(20) {
        let dst = VarRef::from_parts(b[0], le_u32(b, 4))
            .ok_or_else(|| err("bad set array dst kind"))?;
        ext.set_array_recs.push(SetArrayRec {
            dst,
            room: le_u32(b, 8),
            val_start: le_u32(b, 12),
            val_len: le_u32(b, 16),
        });
    }
    let val_total = cur.u32()? as usize;
    ext.set_array_vals = read_u32s(cur, val_total)?;
    Ok(())
}

fn read_form_expr_pieces(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let total = cur.u32()? as usize;
    let raw = cur.take_count(total, FORM_EXPR_PIECE_BYTES)?;
    for b in raw.chunks_exact(FORM_EXPR_PIECE_BYTES) {
        if b[1] > 1 {
            return Err(err("bad form expr align flag"));
        }
        ext.form_expr_pieces.push(FormExprPiece {
            kind: b[0],
            align_left: b[1] != 0,
            expr: le_u32(b, 4),
            width: le_u32(b, 8),
            truthy: le_u32(b, 12),
            falsy: le_u32(b, 16),
        });
    }
    Ok(())
}

fn read_dyn_vars(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let total = cur.u32()? as usize;
    let raw = cur.take_count(total, DYN_VAR_REC_BYTES)?;
    for b in raw.chunks_exact(DYN_VAR_REC_BYTES) {
        ext.dyn_vars.push(DynVarRec {
            base_kind: b[0],
            base_slot: le_u32(b, 4),
            args_start: le_u32(b, 8),
            args_len: le_u32(b, 12),
            dims_start: le_u32(b, 16),
            dims_len: le_u32(b, 20),
        });
    }
    let arg_total = cur.u32()? as usize;
    ext.dyn_var_args = read_u32s(cur, arg_total)?;
    let dim_total = cur.u32()? as usize;
    ext.dyn_var_dims = read_u32s(cur, dim_total)?;
    Ok(())
}

fn read_varsets(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let total = cur.u32()? as usize;
    let raw = cur.take_count(total, VARSET_REC_BYTES)?;
    for b in raw.chunks_exact(VARSET_REC_BYTES) {
        if b[2] > 1 {
            return Err(err("bad varset is_str flag"));
        }
        let dst = VarRef::from_parts(b[0], le_u32(b, 4))
            .ok_or_else(|| err("bad varset dst kind"))?;
        ext.varset_recs.push(VarSetRec {
            dst,
            len: le_u32(b, 8),
            rank: b[1],
            is_str: b[2] != 0,
            term: le_u32(b, 12),
            start: le_u32(b, 16),
            end: le_u32(b, 20),
            name_sid: le_u32(b, 24),
        });
    }
    Ok(())
}

fn read_local_int_inits(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let total = cur.u32()? as usize;
    let raw = cur.take_count(total, 16)?;
    for b in raw.chunks_exact(16) {
        ext.func_local_int_init.push((le_u32(b, 0), le_u32(b, 4), le_i64(b, 8)));
    }
    Ok(())
}

fn read_local_str_inits(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let total = cur.u32()? as usize;
    let raw = cur.take_count(total, 12)?;
    for b in raw.chunks_exact(12) {
        ext.func_local_str_init.push((le_u32(b, 0), le_u32(b, 4), le_u32(b, 8)));
    }
    Ok(())
}

fn read_splits(cur: &mut Cursor<'_>, ext: &mut Extensions) -> Result<(), String> {
    let total = cur.u32()? as usize;
    let raw = cur.take_count(total, SPLIT_REC_BYTES)?;
    for b in raw.chunks_exact(SPLIT_REC_BYTES) {
        let num_kind_raw = le_u32(b, 8);
        if num_kind_raw > u8::MAX as u32 {
            return Err(err("split num_kind exceeds u8"));
        }
        let dst_kind_raw = le_u32(b, 16);
        if dst_kind_raw > u8::MAX as u32 {
            return Err(err("split dst_kind exceeds u8"));
        }
        ext.split_recs.push(SplitRec {
            target: le_u32(b, 0),
            split: le_u32(b, 4),
            num_kind: num_kind_raw as u8,
            num_index: le_u32(b, 12),
            dst_kind: dst_kind_raw as u8,
            dst_index: le_u32(b, 20),
            cap: le_u32(b, 24),
        });
    }
    Ok(())
}

fn read_extensions(cur: &mut Cursor<'_>) -> Result<Extensions, String> {
    let mut ext = Extensions::default();
    if cur.is_empty() {
        return Ok(ext);
    }
    if cur.take(4)? != EXT_MAGIC {
        return Err(err("bad extension magic"));
    }
    if cur.u32()? != 1 {
        return Err(err("unsupported extension version"));
    }
    ext.for_recs = read_for_recs(cur)?;
    ext.switch_cases = read_switch_cases(cur)?;
    if cur.is_empty() { return Ok(ext); }
    read_call_tables(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_param_tables(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_param_defaults(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_global_inits(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_set_arrays(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_form_expr_pieces(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_dyn_vars(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_varsets(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_local_int_inits(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_local_str_inits(cur, &mut ext)?;
    if cur.is_empty() { return Ok(ext); }
    read_splits(cur, &mut ext)?;
    Ok(ext)
}

pub(super) fn decode(bytes: &[u8]) -> Result<FlatImage, String> {
    if bytes.len() < HEADER_BYTES {
        return Err(err("truncated header"));
    }
    let mut cur = Cursor::new(bytes);
    let h = read_header(&mut cur)?;
    let ops = cur.take(h.stmt_count)?.to_vec();
    let sites = read_sites(&mut cur, h.stmt_count)?;
    let exprs = read_exprs(&mut cur, h.expr_count)?;
    let expr_consts = read_i64s(&mut cur, h.const_count)?;
    let expr_str_ids = read_u32s(&mut cur, h.str_id_count)?;
    let forms = read_forms(&mut cur, h.form_count)?;
    let pieces = read_pieces(&mut cur, h.piece_count)?;
    let strings = read_strings(&mut cur, h.string_count)?;
    let expr_pool = read_expr_pools(&mut cur, h.form_count)?;
    let funcs = read_funcs(&mut cur, h.func_count, h.stmt_count, h.version)?;
    let e = read_extensions(&mut cur)?;
    if !cur.is_empty() {
        return Err(err("trailing bytes"));
    }
    let b = ProgramBuilder {
        tables: ImageTables {
            funcs,
            ops, sites, exprs, expr_consts, expr_str_ids, forms, pieces, expr_pool, strings,
            call_exprs: e.call_exprs,
            call_args: e.call_args,
            global_int_init: e.global_int_init,
            global_str_init: e.global_str_init,
            func_params: e.func_params,
            func_param_defaults: e.func_param_defaults,
            func_local_int_init: e.func_local_int_init,
            func_local_str_init: e.func_local_str_init,
            globals_int: h.globals_int,
            globals_str: h.globals_str,
            globals_real: 0,
            block_blocks: h.block_blocks,
            split_recs: e.split_recs,
            set_array_recs: e.set_array_recs,
            set_array_vals: e.set_array_vals,
            for_recs: e.for_recs,
            switch_cases: e.switch_cases,
            call_arg_specs: e.call_arg_specs,
            form_expr_pieces: e.form_expr_pieces,
            dyn_vars: e.dyn_vars,
            dyn_var_args: e.dyn_var_args,
            dyn_var_dims: e.dyn_var_dims,
            varset_recs: e.varset_recs,
            named_vars: NamedVarTable::new(0, 0, 0),
            ..ImageTables::default()
        },
        undo: Vec::new(),
        mark_depth: 0,
    };
    b.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_image_with_extension() -> Vec<u8> {
        let mut b = ProgramBuilder::new();
        b.globals(1, 0);
        let zero = b.int_const(0);
        let one = b.int_const(1);
        b.add_stmt(OP_RETURN, Site::Return { expr: zero });
        let rec = b.add_for_rec(None, zero, one, NO_EXPR);
        b.set_for_bounds(rec, 0, 0).unwrap();
        b.add_func(FuncMeta {
            name: "MAIN".to_string(),
            entry: 0,
            end: 1,
            local_int: 0,
            local_str: 0,
            arg_int: 0,
            arg_str: 0,
            int_required: 0,
            str_required: 0,
            int_defaults: Vec::new(),
            str_defaults: Vec::new(),
        });
        b.encode().expect("valid ERIM fixture")
    }

    #[test]
    fn cursor_distinguishes_truncation_from_width_overflow() {
        let mut cur = Cursor::new(&[1, 2, 3]);
        assert_eq!(cur.take(4).unwrap_err(), err("truncated section"));
        assert_eq!(cur.take_count(usize::MAX, 4).unwrap_err(), err("size overflow"));
        assert_eq!(cur.remaining(), 3, "failed reads do not advance cursor");
    }

    #[test]
    fn decode_rejects_bad_extension_version_tail_truncation_and_trailing_bytes() {
        let good = minimal_image_with_extension();
        let mut cur = Cursor::new(&good);
        let h = read_header(&mut cur).unwrap();
        let _ = cur.take(h.stmt_count).unwrap();
        assert!(read_sites(&mut cur, h.stmt_count).is_ok());
        assert!(read_exprs(&mut cur, h.expr_count).is_ok());
        assert!(read_i64s(&mut cur, h.const_count).is_ok());
        assert!(read_u32s(&mut cur, h.str_id_count).is_ok());
        assert!(read_forms(&mut cur, h.form_count).is_ok());
        assert!(read_pieces(&mut cur, h.piece_count).is_ok());
        assert!(read_strings(&mut cur, h.string_count).is_ok());
        assert!(read_expr_pools(&mut cur, h.form_count).is_ok());
        let funcs = read_funcs(&mut cur, h.func_count, h.stmt_count, h.version);
        assert!(funcs.is_ok(), "read_funcs failed: {:?}", funcs.err());
        let ext_pos = cur.off;
        assert_eq!(&good[ext_pos..ext_pos + 4], EXT_MAGIC);

        let mut bad_magic = good.clone();
        bad_magic[ext_pos] ^= 0xFF;
        assert_eq!(decode(&bad_magic).unwrap_err(), err("bad extension magic"));

        let mut bad_version = good.clone();
        bad_version[ext_pos + 4..ext_pos + 8].copy_from_slice(&2u32.to_le_bytes());
        assert_eq!(decode(&bad_version).unwrap_err(), err("unsupported extension version"));

        let truncated = &good[..good.len() - 1];
        assert_eq!(decode(truncated).unwrap_err(), err("truncated section"));

        let mut trailing = good.clone();
        trailing.push(0xAA);
        assert_eq!(decode(&trailing).unwrap_err(), err("trailing bytes"));
        assert!(decode(&good).is_ok(), "untouched fixture still decodes: {:?}", decode(&good).err());
    }
}
