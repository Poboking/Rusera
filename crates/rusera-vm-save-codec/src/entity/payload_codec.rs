//! EntitySnapshot ↔ 大端字节（Kotlin `EntityPayloadCodec.kt` 1:1 port）。
//!
//! `.rt2` 容器的**实体段**载荷；容器组装/CRC/分片归 `sidecar.rs` 与 `SaveService`。
//! 布局（大端）：
//! ```text
//! u32 version=2
//! u32 slotCount; ×(u32 slot, u16 generation, u16 pkgShortId, u8 state, u16 archetypeIdx)
//! u16 archetypeCount; ×(u16 len, utf8)
//! u16 fieldCount; ×(u16 len, utf8, u8 type, u8 entityRef,
//!                    u32 intCount ×(u32 slot, i64 value),
//!                    u32 strCount ×(u32 slot, u16 len, utf8))
//! u16 relationKindCount; ×(u16 len, utf8)
//! u32 edgeCount; ×(i64 from, u16 kindIdx, i64 to, i64 value)
//! ```
//! fail-closed：截断 / 下标越界 / 状态非法 / entity-ref 非良构一律拒绝。
//! 锚：`EntityPayloadCodec.kt:35-238`。

use crate::entity::beio::{BeReader, BeWriter};
use crate::entity::contracts::ComponentFieldType;
use crate::entity::error::{EntityError, EntityErrorKind};
use crate::entity::id_codec::{EntityIdCodec, MAX_GENERATION, MAX_PKG_SHORT_ID};
use crate::entity::snapshot::{
    EdgeSnapshot, EntitySnapshot, FieldSnapshot, IntLongPair, IntStringPair, SlotSnapshot,
};

const VERSION: i32 = 2;
const TYPE_INT: u8 = 0;
const TYPE_STR: u8 = 1;

fn encoded_i32_len(len: usize, what: &str) -> Result<i32, EntityError> {
    i32::try_from(len).map_err(|_| {
        EntityError::with_kind(
            EntityErrorKind::CapacityExceeded,
            format!("实体段 {what} 数超 i32 容量: {len}"),
        )
    })
}

fn encoded_u16(value: i32, what: &str) -> Result<u16, EntityError> {
    u16::try_from(value).map_err(|_| {
        EntityError::with_kind(
            EntityErrorKind::CapacityExceeded,
            format!("实体段 {what} 超 u16 容量: {value}"),
        )
    })
}

fn count_bounded_by_bytes(count: usize, item_min: usize, remaining: usize, what: &str) -> Result<(), EntityError> {
    if count.saturating_mul(item_min) > remaining {
        return Err(EntityError::with_kind(
            EntityErrorKind::Truncated,
            format!("实体段 {what} 计数 {count} 超过剩余 {remaining} 字节所能容纳的上限"),
        ));
    }
    Ok(())
}

/// 编码快照为大端字节。锚：`EntityPayloadCodec.kt:57-94`。
pub fn encode(snapshot: &EntitySnapshot) -> Result<Vec<u8>, EntityError> {
    let mut w = BeWriter::new();
    w.write_i32(VERSION);
    w.write_i32(encoded_i32_len(snapshot.slots.len(), "槽")?);
    for s in &snapshot.slots {
        w.write_i32(s.slot);
        w.write_u16(encoded_u16(s.generation, "generation")?);
        w.write_u16(encoded_u16(s.pkg_short_id, "pkgShortId")?);
        w.write_u8(s.state as u8);
        w.write_u16(encoded_u16(s.archetype_idx, "archetypeIdx")?);
    }
    write_name_table(&mut w, &snapshot.archetypes)?;
    w.write_u16(u16::try_from(snapshot.fields.len()).map_err(|_| {
        EntityError::with_kind(
            EntityErrorKind::CapacityExceeded,
            format!("实体段字段数超 u16 容量: {}", snapshot.fields.len()),
        )
    })?);
    for f in &snapshot.fields {
        write_name(&mut w, &f.name)?;
        w.write_u8(if f.type_ == ComponentFieldType::Int {
            TYPE_INT
        } else {
            TYPE_STR
        });
        w.write_u8(if f.is_entity_ref { 1 } else { 0 });
        w.write_i32(encoded_i32_len(f.int_values.len(), "整数值")?);
        for p in &f.int_values {
            w.write_i32(p.slot);
            w.write_i64(p.value);
        }
        w.write_i32(encoded_i32_len(f.str_values.len(), "字符串值")?);
        for p in &f.str_values {
            w.write_i32(p.slot);
            write_name(&mut w, &p.value)?;
        }
    }
    write_name_table(&mut w, &snapshot.relation_kinds)?;
    w.write_i32(encoded_i32_len(snapshot.edges.len(), "边")?);
    for e in &snapshot.edges {
        w.write_i64(e.from);
        w.write_u16(encoded_u16(e.kind_idx, "关系类型下标")?);
        w.write_i64(e.to);
        w.write_i64(e.value);
    }
    Ok(w.into_bytes())
}

/// 解码字节为快照；截断统一包成「实体段截断」，语义校验原样上抛。锚：`:97-109`。
pub fn decode(bytes: &[u8]) -> Result<EntitySnapshot, EntityError> {
    let snapshot = read_snapshot(bytes).map_err(|e| {
        if e.kind == EntityErrorKind::Truncated {
            EntityError::with_kind(
                EntityErrorKind::Truncated,
                format!(
                    "实体段截断：剩余字节不足（共 {} 字节）：{}",
                    bytes.len(),
                    e.message
                ),
            )
        } else {
            e
        }
    })?;
    validate(&snapshot)?;
    Ok(snapshot)
}

fn read_snapshot(bytes: &[u8]) -> Result<EntitySnapshot, EntityError> {
    let mut r = BeReader::new(bytes);
    let version = r.read_i32()?;
    if version != VERSION {
        return Err(EntityError::with_kind(
            EntityErrorKind::InvalidFormat,
            format!("实体段版本不支持: {version}（本读取面只认 {VERSION}）"),
        ));
    }
    let slot_count = r.read_i32()?;
    if slot_count < 0 {
        return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, "实体段槽数为负"));
    }
    count_bounded_by_bytes(slot_count as usize, 11, r.remaining(), "槽")?;
    let mut slots = Vec::with_capacity(slot_count as usize);
    for _ in 0..slot_count {
        slots.push(SlotSnapshot {
            slot: r.read_i32()?,
            generation: r.read_u16()? as i32,
            pkg_short_id: r.read_u16()? as i32,
            state: r.read_u8()? as i32,
            archetype_idx: r.read_u16()? as i32,
        });
    }
    let archetypes = read_name_table(&mut r, "原型")?;
    let field_count = r.read_u16()?;
    count_bounded_by_bytes(field_count as usize, 12, r.remaining(), "字段")?;
    let mut fields = Vec::with_capacity(field_count as usize);
    for _ in 0..field_count {
        let name = read_name(&mut r, "字段")?;
        let type_ = match r.read_u8()? {
            TYPE_INT => ComponentFieldType::Int,
            TYPE_STR => ComponentFieldType::Str,
            b => {
                return Err(EntityError::with_kind(
                    EntityErrorKind::InvalidFormat,
                    format!("实体段字段 {name} 的类型字节非法: {b}"),
                ))
            }
        };
        let is_ref = match r.read_u8()? {
            0 => false,
            1 => true,
            b => {
                return Err(EntityError::with_kind(
                    EntityErrorKind::InvalidFormat,
                    format!("实体段字段 {name} 的 entityRef 字节非法: {b}"),
                ))
            }
        };
        let int_count = r.read_i32()?;
        if int_count < 0 {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("实体段字段 {name} 的 int 值数为负"),
            ));
        }
        count_bounded_by_bytes(int_count as usize, 12, r.remaining(), "整数值")?;
        let mut int_values = Vec::with_capacity(int_count as usize);
        for _ in 0..int_count {
            int_values.push(IntLongPair {
                slot: r.read_i32()?,
                value: r.read_i64()?,
            });
        }
        let str_count = r.read_i32()?;
        if str_count < 0 {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("实体段字段 {name} 的 str 值数为负"),
            ));
        }
        count_bounded_by_bytes(str_count as usize, 6, r.remaining(), "字符串值")?;
        let mut str_values = Vec::with_capacity(str_count as usize);
        let value_label = format!("字段 {name} 的值");
        for _ in 0..str_count {
            str_values.push(IntStringPair {
                slot: r.read_i32()?,
                value: read_name(&mut r, &value_label)?,
            });
        }
        fields.push(FieldSnapshot {
            name,
            type_,
            is_entity_ref: is_ref,
            int_values,
            str_values,
        });
    }
    let relation_kinds = read_name_table(&mut r, "关系类型")?;
    let edge_count = r.read_i32()?;
    if edge_count < 0 {
        return Err(EntityError::with_kind(EntityErrorKind::InvalidFormat, "实体段边数为负"));
    }
    count_bounded_by_bytes(edge_count as usize, 26, r.remaining(), "边")?;
    let mut edges = Vec::with_capacity(edge_count as usize);
    for _ in 0..edge_count {
        edges.push(EdgeSnapshot {
            from: r.read_i64()?,
            kind_idx: r.read_u16()? as i32,
            to: r.read_i64()?,
            value: r.read_i64()?,
        });
    }
    if r.remaining() != 0 {
        return Err(EntityError::with_kind(
            EntityErrorKind::InvalidFormat,
            format!("实体段尾部有 {} 字节残留（格式不符）", r.remaining()),
        ));
    }
    Ok(EntitySnapshot::new(
        slots,
        archetypes,
        fields,
        relation_kinds,
        edges,
    ))
}

/// 语义校验（下标/状态/entity-ref 良构；编解码两侧共用出口闸）。锚：`:168-203`。
fn validate(s: &EntitySnapshot) -> Result<(), EntityError> {
    for slot in &s.slots {
        if slot.state != 0 && !crate::entity::contracts::EntityLifecycle::is_valid(slot.state) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("实体段槽 {} 的状态非法: {}", slot.slot, slot.state),
            ));
        }
        if slot.state != 0 && !(0..s.archetypes.len() as i32).contains(&slot.archetype_idx) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!(
                    "实体段槽 {} 的原型下标 {} 越界（共 {}）",
                    slot.slot,
                    slot.archetype_idx,
                    s.archetypes.len()
                ),
            ));
        }
        if !(0..=MAX_GENERATION).contains(&slot.generation) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("实体段槽 {} 的 generation 越域: {}", slot.slot, slot.generation),
            ));
        }
        if !(1..=MAX_PKG_SHORT_ID).contains(&slot.pkg_short_id) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("实体段槽 {} 的 pkgShortId 越域: {}", slot.slot, slot.pkg_short_id),
            ));
        }
    }
    for e in &s.edges {
        if !(0..s.relation_kinds.len() as i32).contains(&e.kind_idx) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!(
                    "实体段边的类型下标 {} 越界（共 {}）",
                    e.kind_idx,
                    s.relation_kinds.len()
                ),
            ));
        }
        if !EntityIdCodec::is_well_formed(e.from) || !EntityIdCodec::is_well_formed(e.to) {
            return Err(EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!(
                    "实体段边端点不是良构 EntityId（from={:#x} to={:#x}）",
                    e.from as u64, e.to as u64
                ),
            ));
        }
    }
    for f in &s.fields {
        if f.is_entity_ref && f.type_ == ComponentFieldType::Int {
            for p in &f.int_values {
                if !EntityIdCodec::is_well_formed(p.value) {
                    return Err(EntityError::with_kind(
                        EntityErrorKind::InvalidFormat,
                        format!(
                            "实体段 entity-ref 字段 {} 的值不是良构 EntityId：{:#x}",
                            f.name, p.value as u64
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn write_name_table(w: &mut BeWriter, names: &[String]) -> Result<(), EntityError> {
    if names.len() > u16::MAX as usize {
        return Err(EntityError::with_kind(
            EntityErrorKind::CapacityExceeded,
            format!("名表超 u16 容量: {}", names.len()),
        ));
    }
    w.write_u16(names.len() as u16);
    for n in names {
        write_name(w, n)?;
    }
    Ok(())
}

fn write_name(w: &mut BeWriter, name: &str) -> Result<(), EntityError> {
    let bytes = name.as_bytes();
    if bytes.len() > u16::MAX as usize {
        return Err(EntityError::with_kind(
            EntityErrorKind::CapacityExceeded,
            format!("名字超 u16 容量（{} 字节）: {name}", bytes.len()),
        ));
    }
    w.write_u16(bytes.len() as u16);
    w.write_bytes(bytes);
    Ok(())
}

fn read_name_table(r: &mut BeReader, what: &str) -> Result<Vec<String>, EntityError> {
    let count = r.read_u16()?;
    count_bounded_by_bytes(count as usize, 2, r.remaining(), what)?;
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        out.push(read_name(r, what)?);
    }
    Ok(out)
}

fn read_name(r: &mut BeReader, what: &str) -> Result<String, EntityError> {
    let len = r.read_u16()? as usize;
    if len > r.remaining() {
        return Err(EntityError::with_kind(
            EntityErrorKind::Truncated,
            format!(
                "{what} 名长 {len} 越出剩余字节（{}）——实体段截断",
                r.remaining()
            ),
        ));
    }
    let bytes = r.read_bytes(len)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|e| {
            EntityError::with_kind(
                EntityErrorKind::InvalidFormat,
                format!("{what} 名不是 UTF-8: {e}"),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::snapshot::{EdgeSnapshot, FieldSnapshot, SlotSnapshot};

    fn sample() -> EntitySnapshot {
        EntitySnapshot::new(
            vec![SlotSnapshot {
                slot: 0,
                generation: 3,
                pkg_short_id: 2,
                state: 1,
                archetype_idx: 0,
            }],
            vec!["Hero".to_string()],
            vec![FieldSnapshot {
                name: "LEVEL".to_string(),
                type_: ComponentFieldType::Int,
                is_entity_ref: false,
                int_values: vec![IntLongPair { slot: 0, value: 42 }],
                str_values: vec![],
            }],
            vec!["KIN".to_string()],
            vec![EdgeSnapshot {
                from: 0x0002_0003_0000_0000,
                kind_idx: 0,
                to: 0x0002_0003_0000_0001,
                value: 100,
            }],
        )
    }

    #[test]
    fn encode_decode_roundtrip() {
        let bytes = encode(&sample()).unwrap();
        let decoded = decode(&bytes).unwrap();
        assert_eq!(decoded, sample());
    }

    #[test]
    fn decode_rejects_bad_version_and_truncation() {
        let mut bytes = encode(&sample()).unwrap();
        bytes[0] = 99;
        assert!(decode(&bytes).is_err());
        let truncated = encode(&sample());
        let mut t = truncated.unwrap();
        t.truncate(t.len() - 3);
        assert!(decode(&t).is_err());
    }

    #[test]
    fn decode_error_kinds_are_structured() {
        let mut version = encode(&sample()).unwrap();
        version[0] = 99;
        assert_eq!(decode(&version).unwrap_err().kind, EntityErrorKind::InvalidFormat);
        let mut truncated = encode(&sample()).unwrap();
        truncated.truncate(truncated.len() - 3);
        let error = decode(&truncated).unwrap_err();
        assert_eq!(error.kind, EntityErrorKind::Truncated, "{error}");
        assert!(error.message.contains("实体段截断"), "{error}");
    }

    #[test]
    fn decode_rejects_bad_state_and_dangling_index() {
        let mut s = sample();
        s.slots[0].state = 9;
        assert!(encode(&s).is_ok()); // 编码不校验语义
        assert!(decode(&encode(&s).unwrap()).is_err());
        let mut s2 = sample();
        s2.slots[0].archetype_idx = 99;
        assert!(decode(&encode(&s2).unwrap()).is_err());
    }

    #[test]
    fn forged_counts_fail_before_allocation_and_unrepresentable_encode_values_error() {
        let mut huge_slots = encode(&sample()).unwrap();
        huge_slots[4..8].copy_from_slice(&i32::MAX.to_be_bytes());
        let error = decode(&huge_slots).unwrap_err().to_string();
        assert!(error.contains("超过剩余") && error.contains("字节所能容纳"), "{error}");

        let mut negative_edges = encode(&sample()).unwrap();
        let edge_offset = negative_edges.len() - 26 - 4;
        negative_edges[edge_offset..edge_offset + 4].copy_from_slice(&(-1i32).to_be_bytes());
        assert!(decode(&negative_edges).is_err());

        let mut bad_kind = sample();
        bad_kind.edges[0].kind_idx = 70_000;
        let error = encode(&bad_kind).expect_err("kind index narrowing must be checked");
        assert!(error.to_string().contains("关系类型下标"), "{error}");
        let mut bad_generation = sample();
        bad_generation.slots[0].generation = -1;
        assert!(encode(&bad_generation).is_err(), "generation 不得静默截成 65535");
    }
}
