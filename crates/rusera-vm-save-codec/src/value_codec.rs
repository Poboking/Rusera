//! 存档二进制值体（变量记录 value body）单一编解码核。
//!
//! - 编码：标量 varint、稀疏数组 RLE（int/str/float）与字符串 S7/UTF-16 写口唯一实现；
//!   二进制容器编码器 `binary::put_string` 复用本模块 `put_s7`。
//! - 解码：先过 `binary::validate_value_bytes` 严格校验闸（容器装载与变量桥共用的单一
//!   验证权威），再物化为 typed [`Decoded`]；失败统一 [`ValueCodecError`]（值内字节偏移 +
//!   中文诊断），桥层只把偏移/文案搬进 `BridgeError::Entry`。
//! - 锚：Kotlin `SaveFormat` / `SaveData.variables` 值体布局。

use crate::model::RawEntry;

pub const TAG_INT: u8 = 0;
pub const TAG_INT1D: u8 = 1;
pub const TAG_INT2D: u8 = 2;
pub const TAG_INT3D: u8 = 3;
pub const TAG_FLOAT: u8 = 4;
pub const TAG_FLOAT1D: u8 = 5;
pub const TAG_FLOAT2D: u8 = 6;
pub const TAG_FLOAT3D: u8 = 7;
pub const TAG_STR: u8 = 16;
pub const TAG_STR1D: u8 = 17;
pub const TAG_STR2D: u8 = 18;
pub const TAG_STR3D: u8 = 19;
pub const TAG_EOF: u8 = 0xFF;

/// 值体编解码错误：带值内字节偏移与统一中文诊断（`BridgeError::Entry` 直接携带）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueCodecError {
    pub offset: usize,
    pub detail: String,
}

impl ValueCodecError {
    fn new(offset: usize, detail: impl Into<String>) -> Self {
        Self {
            offset,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for ValueCodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "值偏移 {}: {}", self.offset, self.detail)
    }
}

pub fn read_u16(data: &[u8], p: &mut usize) -> Result<u16, ValueCodecError> {
    let at = *p;
    let b = data.get(at..at.saturating_add(2)).ok_or_else(|| {
        ValueCodecError::new(at, format!("u16 截断（剩余 {} 字节）", data.len().saturating_sub(at)))
    })?;
    *p += 2;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

pub fn read_i32(data: &[u8], p: &mut usize) -> Result<i32, ValueCodecError> {
    let at = *p;
    let b = data.get(at..at.saturating_add(4)).ok_or_else(|| {
        ValueCodecError::new(at, format!("i32 截断（剩余 {} 字节）", data.len().saturating_sub(at)))
    })?;
    *p += 4;
    Ok(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

pub fn write_i32(out: &mut Vec<u8>, v: i32) {
    out.extend_from_slice(&v.to_le_bytes());
}

pub fn read_varint(data: &[u8], p: &mut usize) -> Result<(i64, u8), ValueCodecError> {
    let start = *p;
    let first = *data.get(start).ok_or_else(|| {
        ValueCodecError::new(
            start,
            format!("varint 截断（剩余 {} 字节）", data.len().saturating_sub(start)),
        )
    })?;
    *p += 1;
    let v = if first < 0xD0 {
        i64::from(first)
    } else if first == 0xD0 {
        i64::from(read_u16(data, p)? as i16)
    } else if first == 0xD1 {
        i64::from(read_i32(data, p)?)
    } else if first == 0xD2 {
        let at = *p;
        let b = data.get(at..at.saturating_add(8)).ok_or_else(|| {
            ValueCodecError::new(at, format!("i64 截断（剩余 {} 字节）", data.len().saturating_sub(at)))
        })?;
        *p += 8;
        i64::from_le_bytes(b.try_into().expect("读取 8 字节"))
    } else {
        return Err(ValueCodecError::new(start, format!("非法 varint 标记 {first:#x}")));
    };
    Ok((v, first))
}

pub fn put_varint(out: &mut Vec<u8>, v: i64) {
    if (0..=0xCF).contains(&v) {
        out.push(v as u8);
    } else if (i16::MIN as i64..=i16::MAX as i64).contains(&v) {
        out.push(0xD0);
        out.extend_from_slice(&(v as i16).to_le_bytes());
    } else if (i32::MIN as i64..=i32::MAX as i64).contains(&v) {
        out.push(0xD1);
        out.extend_from_slice(&(v as i32).to_le_bytes());
    } else {
        out.push(0xD2);
        out.extend_from_slice(&v.to_le_bytes());
    }
}

pub fn encode_scalar(v: i64) -> Vec<u8> {
    let mut out = Vec::new();
    put_varint(&mut out, v);
    out
}

pub fn decode_scalar(v: &[u8]) -> Result<i64, ValueCodecError> {
    let mut p = 0;
    let (x, _) = read_varint(v, &mut p)?;
    if p != v.len() {
        return Err(ValueCodecError::new(
            p,
            format!("整型标量尾部残留字节：{p}/{}", v.len()),
        ));
    }
    Ok(x)
}

pub fn read_str_units(data: &[u8], p: &mut usize) -> Result<Vec<u16>, ValueCodecError> {
    let mut n = 0usize;
    let mut shift = 0u32;
    loop {
        let at = *p;
        let b = *data
            .get(at)
            .ok_or_else(|| ValueCodecError::new(at, "字符串长度前缀截断"))?;
        *p += 1;
        if shift >= usize::BITS || ((b & 0x7f) as usize).checked_shl(shift).is_none() {
            return Err(ValueCodecError::new(at, "字符串长度前缀溢出"));
        }
        n |= ((b & 0x7f) as usize) << shift;
        if b & 0x80 == 0 {
            break;
        }
        shift += 7;
        if shift > 35 {
            return Err(ValueCodecError::new(at, "字符串长度 varint 过长"));
        }
    }
    if n % 2 != 0 {
        return Err(ValueCodecError::new(
            *p,
            format!("UTF-16 字节长度 {n} 为奇数"),
        ));
    }
    let start = *p;
    let raw = data.get(start..start.saturating_add(n)).ok_or_else(|| {
        ValueCodecError::new(
            start,
            format!(
                "UTF-16 字符串截断（需 {n} 字节，剩余 {}）",
                data.len().saturating_sub(start)
            ),
        )
    })?;
    *p += n;
    let mut out = Vec::with_capacity(n / 2);
    for c in raw.chunks_exact(2) {
        out.push(u16::from_le_bytes([c[0], c[1]]));
    }
    Ok(out)
}

pub fn put_short(out: &mut Vec<u8>, units: &[u16]) {
    // 字符串字节长（S7 varint）写口与 binary::put_string 共用同一实现。
    put_s7(out, units.len() * 2);
    for &u in units {
        out.extend_from_slice(&u.to_le_bytes());
    }
}

pub fn encode_str(s: &[u16]) -> Vec<u8> {
    let mut out = Vec::new();
    put_short(&mut out, s);
    out
}

pub fn decode_str(v: &[u8]) -> Result<Vec<u16>, ValueCodecError> {
    let mut p = 0;
    let s = read_str_units(v, &mut p)?;
    if p != v.len() {
        return Err(ValueCodecError::new(
            p,
            format!("字符串尾部残留字节：{p}/{}", v.len()),
        ));
    }
    Ok(s)
}

pub fn parse_dims(tag: u8, value: &[u8]) -> Result<(usize, Vec<u32>, usize), ValueCodecError> {
    let rank = match tag {
        TAG_INT1D | TAG_FLOAT1D | TAG_STR1D => 1,
        TAG_INT2D | TAG_FLOAT2D | TAG_STR2D => 2,
        TAG_INT3D | TAG_FLOAT3D | TAG_STR3D => 3,
        _ => 0,
    };
    let mut p = 0;
    let mut dims = Vec::with_capacity(rank);
    for _ in 0..rank {
        let at = p;
        let d = read_i32(value, &mut p)?;
        if d < 0 {
            return Err(ValueCodecError::new(at, format!("数组维度为负：{d}")));
        }
        dims.push(d as u32);
    }
    Ok((p, dims, rank))
}

pub fn flat_index(coord: &[usize; 3], dims: &[u32]) -> Option<usize> {
    let mut n = 0usize;
    for i in 0..dims.len() {
        if coord[i] >= dims[i] as usize {
            return None;
        }
        n = n.checked_mul(dims[i] as usize)?.checked_add(coord[i])?;
    }
    Some(n)
}

pub fn jump_coord(
    coord: &mut [usize; 3],
    dims: &[u32],
    axis: usize,
    delta: i64,
    allow_end: bool,
    offset: usize,
) -> Result<(), ValueCodecError> {
    let cur = i64::try_from(coord[axis])
        .map_err(|_| ValueCodecError::new(offset, "数组 RLE 下标溢出"))?;
    let value = cur
        .checked_add(delta)
        .ok_or_else(|| ValueCodecError::new(offset, "数组 RLE 下标溢出"))?;
    let limit = dims[axis] as i64;
    let max = if allow_end { limit } else { limit - 1 };
    if value < 0 || value > max {
        return Err(ValueCodecError::new(
            offset,
            format!("数组 RLE 下标 {value} 越界（合法 0..={max}）"),
        ));
    }
    coord[axis] = value as usize;
    for c in &mut coord[axis + 1..dims.len()] {
        *c = 0;
    }
    Ok(())
}

pub fn decode_int_body_strict(tag: u8, value: &[u8]) -> Result<(Vec<u32>, Vec<i64>), ValueCodecError> {
    let (mut p, dims, rank) = parse_dims(tag, value)?;
    let total = dims
        .iter()
        .try_fold(1usize, |a, &b| a.checked_mul(b as usize))
        .ok_or_else(|| ValueCodecError::new(p, "数组维度乘积溢出"))?;
    let mut out = vec![0i64; total];
    let mut coord = [0usize; 3];
    loop {
        let at = p;
        let first = *value
            .get(at)
            .ok_or_else(|| ValueCodecError::new(at, "整型数组截断（缺少 EOF 终止符）"))?;
        p += 1;
        if first == TAG_EOF as u8 {
            break;
        }
        match first {
            0xF0 => {
                let (v, _) = read_varint(value, &mut p)?;
                jump_coord(&mut coord, &dims, rank - 1, v, false, p)?;
                continue;
            }
            0xF1 if rank >= 2 => {
                let (v, _) = read_varint(value, &mut p)?;
                jump_coord(&mut coord, &dims, rank - 2, v, false, p)?;
                continue;
            }
            0xE0 if rank >= 2 => {
                jump_coord(&mut coord, &dims, rank - 2, 1, true, p)?;
                continue;
            }
            0xF2 if rank == 3 => {
                let (v, _) = read_varint(value, &mut p)?;
                jump_coord(&mut coord, &dims, 0, v, false, p)?;
                continue;
            }
            0xE1 if rank == 3 => {
                jump_coord(&mut coord, &dims, 0, 1, true, p)?;
                continue;
            }
            0xD3..=0xFF => {
                return Err(ValueCodecError::new(
                    at,
                    format!("非法整型数组标记 {first:#x}"),
                ))
            }
            _ => {
                p -= 1;
                let (v, _) = read_varint(value, &mut p)?;
                let idx = flat_index(&coord, &dims)
                    .ok_or_else(|| ValueCodecError::new(p, "整型数组下标越界"))?;
                out[idx] = v;
                coord[rank - 1] += 1;
                continue;
            }
        }
    }
    if p != value.len() {
        return Err(ValueCodecError::new(
            p,
            format!("整型数组尾部残留字节：{p}/{}", value.len()),
        ));
    }
    Ok((dims, out))
}

/// 扁平下标 → 多维坐标（rank ≤ 3，行主序）。
pub fn flat_coords(flat: usize, dims: &[u32]) -> [usize; 3] {
    let mut c = [0usize; 3];
    let mut rem = flat;
    for d in (0..dims.len()).rev() {
        c[d] = rem % dims[d] as usize;
        rem /= dims[d] as usize;
    }
    c
}

/// 写出高维轴跳转（int/str 稀疏数组共用的 RLE 编码核）。
///
/// `coord` 当前游标；把 `axis` 移到 `target`，清零更低维；delta==1 用短增量标记
/// （E0/E1）不带操作数，其余用长跳转（F1/F2）+ varint。
pub fn emit_axis_jump(out: &mut Vec<u8>, coord: &mut [usize; 3], target: usize, axis: usize, rank: usize) {
    let delta = target as i64 - coord[axis] as i64;
    if delta == 0 {
        return;
    }
    let (short_increment, long_jump) = match (rank, axis) {
        (2, 0) | (3, 1) => (0xE0, 0xF1),
        (3, 0) => (0xE1, 0xF2),
        _ => return,
    };
    if delta == 1 {
        out.push(short_increment);
    } else {
        out.push(long_jump);
        put_varint(out, delta);
    }
    for c in &mut coord[axis + 1..rank] {
        *c = 0;
    }
    coord[axis] = target;
}

pub fn encode_ints(_tag: u8, dims: &[u32], values: &[i64]) -> Vec<u8> {
    let mut out = Vec::new();
    for &d in dims {
        write_i32(&mut out, d as i32);
    }
    let rank = dims.len();
    let mut coord = [0usize; 3];
    for (flat, &v) in values.iter().enumerate() {
        if v == 0 {
            continue;
        }
        let c = flat_coords(flat, dims);
        for axis in 0..rank - 1 {
            emit_axis_jump(&mut out, &mut coord, c[axis], axis, rank);
        }
        let last = rank - 1;
        if c[last] > coord[last] {
            out.push(0xF0);
            put_varint(&mut out, (c[last] - coord[last]) as i64);
            coord[last] = c[last];
        }
        put_varint(&mut out, v);
        coord[last] += 1;
    }
    out.push(TAG_EOF);
    out
}

pub fn decode_strs(tag: u8, value: &[u8]) -> Result<(Vec<u32>, Vec<Vec<u16>>), ValueCodecError> {
    let (mut p, dims, rank) = parse_dims(tag, value)?;
    let total = dims
        .iter()
        .try_fold(1usize, |a, &b| a.checked_mul(b as usize))
        .ok_or_else(|| ValueCodecError::new(p, "数组维度乘积溢出"))?;
    let mut out: Vec<Vec<u16>> = vec![Vec::new(); total];
    let mut coord = [0usize; 3];
    loop {
        let at = p;
        let first = *value
            .get(at)
            .ok_or_else(|| ValueCodecError::new(at, "字符串数组截断（缺少 EOF 终止符）"))?;
        p += 1;
        if first == TAG_EOF {
            break;
        }
        match first {
            0xD8 => {
                let s = read_str_units(value, &mut p)?;
                let idx = flat_index(&coord, &dims)
                    .ok_or_else(|| ValueCodecError::new(p, "字符串数组下标越界"))?;
                out[idx] = s;
                coord[rank - 1] += 1;
                continue;
            }
            0xF0 => {
                let (v, _) = read_varint(value, &mut p)?;
                jump_coord(&mut coord, &dims, rank - 1, v, false, p)?;
                continue;
            }
            0xF1 if rank >= 2 => {
                let (v, _) = read_varint(value, &mut p)?;
                jump_coord(&mut coord, &dims, rank - 2, v, false, p)?;
                continue;
            }
            0xE0 if rank >= 2 => {
                jump_coord(&mut coord, &dims, rank - 2, 1, true, p)?;
                continue;
            }
            0xF2 if rank == 3 => {
                let (v, _) = read_varint(value, &mut p)?;
                jump_coord(&mut coord, &dims, 0, v, false, p)?;
                continue;
            }
            0xE1 if rank == 3 => {
                jump_coord(&mut coord, &dims, 0, 1, true, p)?;
                continue;
            }
            other => {
                return Err(ValueCodecError::new(
                    at,
                    format!("非法字符串数组标记 {other:#x}"),
                ))
            }
        }
    }
    if p != value.len() {
        return Err(ValueCodecError::new(
            p,
            format!("字符串数组尾部残留字节：{p}/{}", value.len()),
        ));
    }
    Ok((dims, out))
}

pub fn encode_strs(_tag: u8, dims: &[u32], values: &[Vec<u16>]) -> Vec<u8> {
    let mut out = Vec::new();
    for &d in dims {
        write_i32(&mut out, d as i32);
    }
    let rank = dims.len();
    let mut coord = [0usize; 3];
    for (flat, value) in values.iter().enumerate() {
        if value.is_empty() {
            continue;
        }
        let c = flat_coords(flat, dims);
        for axis in 0..rank - 1 {
            if c[axis] != coord[axis] {
                emit_axis_jump(&mut out, &mut coord, c[axis], axis, rank);
            }
        }
        let last = rank - 1;
        if c[last] > coord[last] {
            out.push(0xF0);
            put_varint(&mut out, (c[last] - coord[last]) as i64);
            coord[last] = c[last];
        }
        out.push(0xD8);
        put_short(&mut out, value);
        coord[last] += 1;
    }
    out.push(TAG_EOF);
    out
}

pub fn encode_floats(tag: u8, dims: &[u32], bits: &[u64]) -> Vec<u8> {
    let mut out = Vec::new();
    if tag >= TAG_FLOAT1D {
        for &d in dims {
            write_i32(&mut out, d as i32);
        }
    }
    for &b in bits {
        out.extend_from_slice(&b.to_le_bytes());
    }
    out
}

pub fn decode_floats(tag: u8, value: &[u8]) -> Result<(Vec<u32>, Vec<u64>), ValueCodecError> {
    let (mut p, dims, _rank) = parse_dims(tag, value)?;
    let total = if dims.is_empty() {
        1
    } else {
        dims.iter()
            .try_fold(1usize, |a, &b| a.checked_mul(b as usize))
            .ok_or_else(|| ValueCodecError::new(p, "数组维度乘积溢出"))?
    };
    let bytes = total
        .checked_mul(8)
        .ok_or_else(|| ValueCodecError::new(p, "浮点数组字节长度溢出"))?;
    let raw = value.get(p..p.saturating_add(bytes)).ok_or_else(|| {
        ValueCodecError::new(
            p,
            format!(
                "浮点数组截断（需 {bytes} 字节，剩余 {}）",
                value.len().saturating_sub(p)
            ),
        )
    })?;
    p += bytes;
    if p != value.len() {
        return Err(ValueCodecError::new(
            p,
            format!("浮点数组尾部残留字节：{p}/{}", value.len()),
        ));
    }
    let mut out = Vec::with_capacity(total);
    for c in raw.chunks_exact(8) {
        out.push(u64::from_le_bytes(c.try_into().expect("读取 8 字节")));
    }
    Ok((dims, out))
}

#[derive(Clone, Debug)]
pub enum Decoded {
    Int { dims: Vec<u32>, data: Vec<i64> },
    Float { dims: Vec<u32>, bits: Vec<u64> },
    Str { dims: Vec<u32>, data: Vec<Vec<u16>> },
}

/// 把 binary 严格校验闸的保存层错误类型翻译为中文标签（不含英文内部文案）。
pub fn validation_kind_label(kind: crate::error::ErrorKind) -> &'static str {
    use crate::error::ErrorKind;
    match kind {
        ErrorKind::TooShort => "字节不足",
        ErrorKind::Truncated => "数据截断",
        ErrorKind::InvalidTag => "记录/数组标记非法",
        ErrorKind::InvalidVarint => "varint 编码非法",
        ErrorKind::InvalidString => "字符串编码非法",
        ErrorKind::NonCanonical => "非规范编码",
        ErrorKind::LimitExceeded => "超出容量上限",
        ErrorKind::InvalidStructure => "结构非法（含尾部残留）",
        _ => "字节结构非法",
    }
}

pub fn decode_entry(entry: &RawEntry) -> Result<Decoded, ValueCodecError> {
    // 严格校验归 binary（唯一权威）；本函数只做 typed 物化，错误带值内偏移。
    crate::binary::validate_value_bytes(entry.tag, &entry.value).map_err(|e| {
        ValueCodecError::new(
            e.offset,
            format!("值体严格校验失败：{}", validation_kind_label(e.kind)),
        )
    })?;
    match entry.tag {
        TAG_INT => Ok(Decoded::Int {
            dims: Vec::new(),
            data: vec![decode_scalar(&entry.value)?],
        }),
        TAG_INT1D | TAG_INT2D | TAG_INT3D => {
            let (dims, data) = decode_int_body_strict(entry.tag, &entry.value)?;
            Ok(Decoded::Int { dims, data })
        }
        TAG_FLOAT | TAG_FLOAT1D | TAG_FLOAT2D | TAG_FLOAT3D => {
            let (dims, bits) = decode_floats(entry.tag, &entry.value)?;
            Ok(Decoded::Float { dims, bits })
        }
        TAG_STR => Ok(Decoded::Str {
            dims: Vec::new(),
            data: vec![decode_str(&entry.value)?],
        }),
        TAG_STR1D | TAG_STR2D | TAG_STR3D => {
            let (dims, data) = decode_strs(entry.tag, &entry.value)?;
            Ok(Decoded::Str { dims, data })
        }
        other => Err(ValueCodecError::new(
            0,
            format!("不支持的记录标签 {other:#x}"),
        )),
    }
}


/// S7 varint 长度前缀写口（字符串字节长 = UTF-16 code units × 2）。
pub fn put_s7(out: &mut Vec<u8>, value: usize) {
    let mut n = value as u64;
    loop {
        let mut byte = (n & 0x7F) as u8;
        n >>= 7;
        if n != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if n == 0 {
            break;
        }
    }
}
