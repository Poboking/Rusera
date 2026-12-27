//! 结构化宿主事件：单行 JSON（v1）编解码 + 有界进程内事件环。
//!
//! 移植自 `core/host/HostEvent.kt:29-346`（schema 见该文件 :4-28）。
//! 与 Kotlin 一致：编码键序固定 `v,seq,t,type,payload`；解码器只认 schema v1，
//! 未知顶层键/未知 type 放行，payload 值必须是字符串。单线程内核用 `VecDeque`
//! （Kotlin 的 `synchronized` 锁在 Rust 单线程 HostBundle 内不需要）。

use std::collections::VecDeque;
use std::fmt;

/// 一条宿主事件（payload 保序，键序即编码序）。锚：HostEvent.kt:29-38。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEvent {
    pub seq: i64,
    pub at_ms: i64,
    pub ty: String,
    pub payload: Vec<(String, String)>,
}

/// 事件行不符合 v1 schema。锚：HostEvent.kt:41。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEventFormatError(pub String);

impl fmt::Display for HostEventFormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for HostEventFormatError {}

/// `HostEvent` 的单行 JSON 编解码（v1）。锚：HostEvent.kt:49-277。
pub struct HostEventCodec;

impl HostEventCodec {
    pub const SCHEMA_VERSION: i64 = 1;
    pub const MAX_TYPE_LENGTH: usize = 64;

    /// 编码为不含换行的一行。锚：HostEvent.kt:58-75。
    pub fn encode(event: &HostEvent) -> Result<String, HostEventFormatError> {
        if event.ty.is_empty() {
            return Err(HostEventFormatError("事件类型不能为空".into()));
        }
        if event.ty.chars().count() > Self::MAX_TYPE_LENGTH {
            return Err(HostEventFormatError(format!(
                "事件类型过长：{}",
                event.ty.chars().count()
            )));
        }
        let mut out = String::with_capacity(96);
        out.push_str("{\"v\":");
        out.push_str(&Self::SCHEMA_VERSION.to_string());
        out.push_str(",\"seq\":");
        out.push_str(&event.seq.to_string());
        out.push_str(",\"t\":");
        out.push_str(&event.at_ms.to_string());
        out.push_str(",\"type\":\"");
        Self::escape(&event.ty, &mut out);
        out.push_str("\",\"payload\":{");
        let mut first = true;
        for (k, v) in &event.payload {
            if !first {
                out.push(',');
            }
            first = false;
            out.push('"');
            Self::escape(k, &mut out);
            out.push_str("\":\"");
            Self::escape(v, &mut out);
            out.push('"');
        }
        out.push_str("}}");
        Ok(out)
    }

    /// 解码一行；不符合 v1 schema 返回 [`HostEventFormatError`]。锚：HostEvent.kt:82-121。
    pub fn decode(line: &str) -> Result<HostEvent, HostEventFormatError> {
        let s = line.trim();
        if s.len() < 2 || !s.starts_with('{') || !s.ends_with('}') {
            return Err(HostEventFormatError(format!("不是 JSON 对象: {line}")));
        }
        let chars: Vec<char> = s.chars().collect();
        let mut p = Parser {
            s: &chars,
            i: 1,
            end: chars.len() - 1,
        };
        let mut version: Option<i64> = None;
        let mut seq: Option<i64> = None;
        let mut at_ms: Option<i64> = None;
        let mut ty: Option<String> = None;
        let mut payload: Vec<(String, String)> = Vec::new();
        loop {
            p.skip_ws();
            if p.at_end() {
                break;
            }
            let key = p.read_string("顶层键")?;
            p.expect(':')?;
            p.skip_ws();
            match key.as_str() {
                "v" => version = Some(p.read_long("v")?),
                "seq" => seq = Some(p.read_long("seq")?),
                "t" => at_ms = Some(p.read_long("t")?),
                "type" => ty = Some(p.read_string("type")?),
                "payload" => payload = p.read_payload()?,
                _ => p.skip_value()?,
            }
            p.skip_ws();
            if p.at_end() {
                break;
            }
            p.expect(',')?;
        }
        let ver = version.ok_or_else(|| HostEventFormatError("缺 schemaVersion(v) 字段".into()))?;
        if ver != Self::SCHEMA_VERSION {
            return Err(HostEventFormatError(format!(
                "不支持的 schemaVersion={ver}（当前 {}）",
                Self::SCHEMA_VERSION
            )));
        }
        let q = seq.ok_or_else(|| HostEventFormatError("缺 seq 字段".into()))?;
        let t = at_ms.ok_or_else(|| HostEventFormatError("缺 t 字段".into()))?;
        let ty = ty.ok_or_else(|| HostEventFormatError("缺 type 字段".into()))?;
        if ty.is_empty() {
            return Err(HostEventFormatError("缺 type 字段或为空".into()));
        }
        if ty.chars().count() > Self::MAX_TYPE_LENGTH {
            return Err(HostEventFormatError(format!("type 过长：{}", ty.chars().count())));
        }
        Ok(HostEvent {
            seq: q,
            at_ms: t,
            ty,
            payload,
        })
    }

    /// JSON 字符串转义（控制字符走 `\u00XX`，非 ASCII 原样）。锚：HostEvent.kt:124-143。
    fn escape(s: &str, out: &mut String) {
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{0008}' => out.push_str("\\b"),
                '\u{000C}' => out.push_str("\\f"),
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04x}", c as u32));
                }
                c => out.push(c),
            }
        }
    }
}

/// 位置式扫描器：只服务本文件自有形状，越界一律转格式异常。锚：HostEvent.kt:146-276。
struct Parser<'a> {
    s: &'a [char],
    i: usize,
    end: usize,
}

impl<'a> Parser<'a> {
    fn at_end(&self) -> bool {
        self.i >= self.end
    }

    fn skip_ws(&mut self) {
        while self.i < self.end && self.s[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn expect(&mut self, c: char) -> Result<(), HostEventFormatError> {
        if self.i >= self.end || self.s[self.i] != c {
            let at: String = self.s[..self.i.min(self.s.len())].iter().collect();
            return Err(HostEventFormatError(format!(
                "期望 '{c}'（位置 {}）: {at}…",
                self.i
            )));
        }
        self.i += 1;
        Ok(())
    }

    fn read_string(&mut self, what: &str) -> Result<String, HostEventFormatError> {
        if self.i >= self.end || self.s[self.i] != '"' {
            return Err(HostEventFormatError(format!("{what} 不是字符串（位置 {}）", self.i)));
        }
        self.i += 1;
        let mut out = String::new();
        while self.i < self.end {
            let ch = self.s[self.i];
            self.i += 1;
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    if self.i >= self.end {
                        return Err(HostEventFormatError(format!("{what} 转义不完整")));
                    }
                    let e = self.s[self.i];
                    self.i += 1;
                    match e {
                        '"' | '\\' | '/' => out.push(e),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'u' => {
                            let unit = self.read_hex4(what)?;
                            let code = if (0xD800..=0xDBFF).contains(&unit) {
                                // JSON 代理对必须合并为一个标量（如 \uD83D\uDE00 → 😀）；
                                // 后随不是低位代理对时保留为 U+FFFD，且不消费后面的转义。
                                if self.i + 6 <= self.end
                                    && self.s[self.i] == '\\'
                                    && self.s[self.i + 1] == 'u'
                                {
                                    let hex: String =
                                        self.s[self.i + 2..self.i + 6].iter().collect();
                                    match u16::from_str_radix(&hex, 16) {
                                        Ok(low) if (0xDC00..=0xDFFF).contains(&low) => {
                                            self.i += 6;
                                            0x1_0000
                                                + ((u32::from(unit) - 0xD800) << 10)
                                                + (u32::from(low) - 0xDC00)
                                        }
                                        _ => 0xFFFD,
                                    }
                                } else {
                                    0xFFFD
                                }
                            } else if (0xDC00..=0xDFFF).contains(&unit) {
                                0xFFFD
                            } else {
                                u32::from(unit)
                            };
                            out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                        }
                        other => {
                            return Err(HostEventFormatError(format!(
                                "{what} 的转义字符非法: \\{other}"
                            )))
                        }
                    }
                }
                other => out.push(other),
            }
        }
        Err(HostEventFormatError(format!("{what} 字符串未闭合")))
    }

    /// 读 4 位十六进制码元（消费 4 个字符）；不足或非法报格式错误。
    fn read_hex4(&mut self, what: &str) -> Result<u16, HostEventFormatError> {
        if self.i + 4 > self.end {
            return Err(HostEventFormatError(format!("{what} 的 \\u 转义不完整")));
        }
        let hex: String = self.s[self.i..self.i + 4].iter().collect();
        let code = u16::from_str_radix(&hex, 16)
            .map_err(|_| HostEventFormatError(format!("{what} 的 \\u 转义非法: {hex}")))?;
        self.i += 4;
        Ok(code)
    }

    fn read_long(&mut self, what: &str) -> Result<i64, HostEventFormatError> {
        let start = self.i;
        if self.i < self.end && (self.s[self.i] == '-' || self.s[self.i] == '+') {
            self.i += 1;
        }
        while self.i < self.end && self.s[self.i].is_ascii_digit() {
            self.i += 1;
        }
        if self.i == start {
            return Err(HostEventFormatError(format!("{what} 不是整数（位置 {start}）")));
        }
        let text: String = self.s[start..self.i].iter().collect();
        text.parse::<i64>()
            .map_err(|_| HostEventFormatError(format!("{what} 不是合法整数: {text}")))
    }

    /// payload：键值都必须是字符串；空对象合法。锚：HostEvent.kt:211-235。
    fn read_payload(&mut self) -> Result<Vec<(String, String)>, HostEventFormatError> {
        self.expect('{')?;
        let mut map = Vec::new();
        self.skip_ws();
        if self.i < self.end && self.s[self.i] == '}' {
            self.i += 1;
            return Ok(map);
        }
        loop {
            self.skip_ws();
            let k = self.read_string("payload 键")?;
            self.skip_ws();
            self.expect(':')?;
            self.skip_ws();
            let v = self.read_string("payload 值（必须是字符串）")?;
            map.push((k, v));
            self.skip_ws();
            if self.i < self.end && self.s[self.i] == ',' {
                self.i += 1;
                continue;
            }
            self.expect('}')?;
            return Ok(map);
        }
    }

    /// 未知顶层键的值：按 JSON 结构跳过（字符串感知）。锚：HostEvent.kt:238-275。
    fn skip_value(&mut self) -> Result<(), HostEventFormatError> {
        if self.i >= self.end {
            return Err(HostEventFormatError("未知键缺少值".into()));
        }
        match self.s[self.i] {
            '"' => {
                self.read_string("未知键的值")?;
            }
            '{' | '[' => self.skip_nested()?,
            _ => {
                let start = self.i;
                while self.i < self.end && self.s[self.i] != ',' && self.s[self.i] != '}' {
                    self.i += 1;
                }
                if self.i == start {
                    return Err(HostEventFormatError("未知键的值无法跳过（位置 {start}）".into()));
                }
            }
        }
        Ok(())
    }

    fn skip_nested(&mut self) -> Result<(), HostEventFormatError> {
        let mut depth = 0i32;
        let mut in_string = false;
        let mut escaped = false;
        while self.i < self.end {
            let ch = self.s[self.i];
            self.i += 1;
            if in_string {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_string = false;
                }
                continue;
            }
            match ch {
                '"' => in_string = true,
                '{' | '[' => depth += 1,
                '}' | ']' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Err(HostEventFormatError("未知键的嵌套值未闭合".into()))
    }
}

/// 进程内有界事件环：序号单调、超容丢最旧并累计 dropped。锚：HostEvent.kt:285-346。
#[derive(Debug)]
pub struct HostEventRing {
    capacity: usize,
    ring: VecDeque<HostEvent>,
    next_seq: i64,
    dropped_count: i64,
}

impl HostEventRing {
    pub const DEFAULT_CAPACITY: usize = 512;

    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "容量必须为正: {capacity}");
        Self {
            capacity,
            ring: VecDeque::with_capacity(capacity),
            next_seq: 0,
            dropped_count: 0,
        }
    }

    /// 发一条事件并返回它（at_ms 由调用方给单调毫秒）。锚：HostEvent.kt:297-314。
    pub fn emit(
        &mut self,
        at_ms: i64,
        ty: &str,
        payload: Vec<(String, String)>,
    ) -> Result<HostEvent, HostEventFormatError> {
        // 与 encode 共用同一校验：空/超长类型或不可编码事件在入环前拒绝，且不消耗序号。
        let event = HostEvent {
            seq: self.next_seq + 1,
            at_ms,
            ty: ty.to_string(),
            payload,
        };
        HostEventCodec::encode(&event)?;
        self.next_seq = event.seq;
        if self.ring.len() >= self.capacity {
            self.ring.pop_front();
            self.dropped_count += 1;
        }
        self.ring.push_back(event.clone());
        Ok(event)
    }

    /// 环内快照（旧→新；副本，不消费）。锚：HostEvent.kt:317。
    pub fn snapshot(&self) -> Vec<HostEvent> {
        self.ring.iter().cloned().collect()
    }

    /// 尾 n 条（旧→新；n=0 返回空）。锚：HostEvent.kt:320-326。
    pub fn tail(&self, n: usize) -> Vec<HostEvent> {
        if n == 0 {
            return Vec::new();
        }
        let from = self.ring.len().saturating_sub(n);
        self.ring.iter().skip(from).cloned().collect()
    }

    pub fn emitted(&self) -> i64 {
        self.next_seq
    }

    pub fn dropped(&self) -> i64 {
        self.dropped_count
    }

    /// 清空（序号继续单调，不复位）。锚：HostEvent.kt:335-340。
    pub fn clear(&mut self) {
        self.dropped_count += self.ring.len() as i64;
        self.ring.clear();
    }
}

#[cfg(test)]
mod host_p4_event_emit_validation_tests {
    use super::*;

    #[test]
    fn emit_reuses_encode_validation_and_does_not_consume_sequence_on_reject() {
        let mut ring = HostEventRing::new(4);
        assert!(ring.emit(1, "", vec![]).is_err());
        assert!(ring.emit(2, &"x".repeat(HostEventCodec::MAX_TYPE_LENGTH + 1), vec![]).is_err());
        assert_eq!(ring.snapshot().len(), 0);
        let ok = ring.emit(3, "ok", vec![]).unwrap();
        assert_eq!(ok.seq, 1, "rejected emits must not consume seq");
        assert_eq!(ring.snapshot().len(), 1);
        assert!(HostEventCodec::encode(&ring.snapshot()[0]).is_ok());
    }
}
