//! 交互显示快照（`OP_SESSION_DISPLAY` → `REPLY_DISPLAY`）wire DTO。
//!
//! 把 Rust `LineBufferConsole` 的行/段/按钮/图片模型原样投影给壳层渲染，避免壳层再从
//! 低层 chunk 重写 HTML 展平、自动按钮拆段与折行逻辑。颜色编码约定：`0xRRGGBB`（`0..=0xFFFFFF`），
//! `-1` = 未显式设置（壳层用默认前景/背景色补齐）。

use crate::cmd::Text;
use crate::codec::{put_seq_len, put_text, Reader, WireOut};
use crate::error::WireError;

/// `style_flags` / `style_mask` / `font_style` 共用位：粗体。
pub const STYLE_FLAG_BOLD: u8 = 1 << 0;
/// `style_flags` / `style_mask` / `font_style` 共用位：斜体。
pub const STYLE_FLAG_ITALIC: u8 = 1 << 1;
/// `style_flags` / `style_mask` / `font_style` 共用位：删除线。
pub const STYLE_FLAG_STRIKE: u8 = 1 << 2;
/// `style_flags` / `style_mask` / `font_style` 共用位：下划线。
pub const STYLE_FLAG_UNDERLINE: u8 = 1 << 3;

/// 文本段（段样式与字体已冻结）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisplaySegmentWire {
    /// 段文本（UTF-16 代码元）。
    pub text: Text,
    /// `0xRRGGBB` 前景色（已按默认值解析）。
    pub fore_color: i32,
    /// 样式位掩码（1 粗体 / 2 斜体 / 4 删除线 / 8 下划线）。
    pub style_mask: i32,
    /// 字体名。
    pub font_name: Text,
    /// 段种类（0 Text / 1 Button / 2 Plain / 3 Html / 4 Error）。
    pub kind: u8,
    /// HTML_PRINT toPrintBuffer 标志。
    pub html_option: u8,
}

impl DisplaySegmentWire {
    pub(crate) fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.text)?;
        out.put_i32(self.fore_color);
        out.put_i32(self.style_mask);
        put_text(out, &self.font_name)?;
        out.put_u8(self.kind);
        out.put_u8(self.html_option);
        Ok(())
    }

    pub(crate) fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self {
            text: r.read_text_vec()?,
            fore_color: r.read_i32()?,
            style_mask: r.read_i32()?,
            font_name: r.read_text_vec()?,
            kind: r.read_u8()?,
            html_option: r.read_u8()?,
        })
    }
}

/// 行内按钮区间与值（列坐标相对行首）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisplayButtonWire {
    /// 起始半角列（含）。
    pub start_col: i32,
    /// 结束半角列（不含）。
    pub end_col: i32,
    /// 值种类：0 = `int_value`；1 = `str_value`。
    pub value_kind: u8,
    /// 整数按钮值（`value_kind=0` 有效）。
    pub int_value: i64,
    /// 字符串按钮值（`value_kind=1` 有效，UTF-16）。
    pub str_value: Text,
    /// 按钮显示标签（UTF-16）。
    pub label: Text,
    /// 按钮世代号。
    pub generation: i64,
    /// 源按钮分组编号（折行跨行同号）。
    pub group_id: i32,
    /// 按钮专属颜色 `0xRRGGBB`，`-1` 表示随段前景色。
    pub color_rgb: i32,
    /// 按钮可见文本在本行可见文本（按序拼接 `segments[].text`）中的起始 UTF-16 下标（含）。
    /// `-1` = 未知（HTML 抽取器近似按钮 / 旧生产端），消费端回退旧定位。
    /// 生产端真相：`print_button` 的 label 段起始下标（精确）。
    pub text_start: i32,
    /// 按钮可见文本的结束 UTF-16 下标（不含）；`-1` = 未知。半开区间 `[text_start, text_end)`。
    pub text_end: i32,
}

impl DisplayButtonWire {
    pub(crate) fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_i32(self.start_col);
        out.put_i32(self.end_col);
        out.put_u8(self.value_kind);
        out.put_i64(self.int_value);
        put_text(out, &self.str_value)?;
        put_text(out, &self.label)?;
        out.put_i64(self.generation);
        out.put_i32(self.group_id);
        out.put_i32(self.color_rgb);
        out.put_i32(self.text_start);
        out.put_i32(self.text_end);
        Ok(())
    }

    pub(crate) fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self {
            start_col: r.read_i32()?,
            end_col: r.read_i32()?,
            value_kind: r.read_u8()?,
            int_value: r.read_i64()?,
            str_value: r.read_text_vec()?,
            label: r.read_text_vec()?,
            generation: r.read_i64()?,
            group_id: r.read_i32()?,
            color_rgb: r.read_i32()?,
            text_start: r.read_i32()?,
            text_end: r.read_i32()?,
        })
    }
}

/// 行内 `<img>` 图片引用（相对行顶的像素坐标；宽高 `0` 表示渲染层按默认/比例解析）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisplayImageWire {
    /// 主资源名（UTF-16）。
    pub src: Text,
    /// 像素标志：bit0 w_is_px、bit1 h_is_px、bit2 y_is_px。
    pub flags: u8,
    /// x 偏移（像素或当前列）。
    pub x: i32,
    /// y 偏移。
    pub y: i32,
    /// 宽。
    pub w: i32,
    /// 高。
    pub h: i32,
    /// 缺图回落文本（UTF-16）。
    pub alt: Text,
}

impl DisplayImageWire {
    pub(crate) fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.src)?;
        out.put_u8(self.flags);
        out.put_i32(self.x);
        out.put_i32(self.y);
        out.put_i32(self.w);
        out.put_i32(self.h);
        put_text(out, &self.alt)?;
        Ok(())
    }

    pub(crate) fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let src = r.read_text_vec()?;
        let flags = r.read_u8()?;
        Ok(Self {
            src,
            flags,
            x: r.read_i32()?,
            y: r.read_i32()?,
            w: r.read_i32()?,
            h: r.read_i32()?,
            alt: r.read_text_vec()?,
        })
    }
}

/// 行标志位 `DisplayLineWire::flags` 的 bit0：本行是物理行尾（`_LINE_END`）。
///
/// 这四个常量是跨语言契约的生产端唯一真相：Kotlin 消费端
/// `app/.../kernel/KernelSessionWire.kt` 的 `LINE_F_LINE_END` 等必须与之一致，
/// 由 `devtools/wire_contract_check.py` 校验（防手抄漂移）。
pub const LINE_FLAG_LINE_END: u16 = 1 << 0;
/// 行标志 bit1：逻辑行成员（不算独立换行）。
pub const LINE_FLAG_LOGICAL: u16 = 1 << 1;
/// 行标志 bit2：临时行（可被 REUSELASTLINE 覆盖）。
pub const LINE_FLAG_TEMPORARY: u16 = 1 << 2;
/// 行标志 bit3：禁止折行（`no_break`）。
pub const LINE_FLAG_NO_BREAK: u16 = 1 << 3;

/// 输入标志 `input_flags` 的 bit0：宏输入开启（`DISABLE/ENABLE_INPUT_MACRO` 生效）。
pub const INPUT_FLAG_MACRO: u8 = 1 << 0;
/// 输入标志 bit1：本次等待带默认值（空提交取默认，与空串走默认值语义一致）。
pub const INPUT_FLAG_HAS_DEF: u8 = 1 << 1;

/// 一行显示快照。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisplayLineWire {
    /// 行标志位组合：`LINE_FLAG_LINE_END` / `LINE_FLAG_LOGICAL` / `LINE_FLAG_TEMPORARY` /
    /// `LINE_FLAG_NO_BREAK`（bit0..bit3）。
    pub flags: u16,
    /// 对齐：0 左 / 1 中 / 2 右。
    pub alignment: u8,
    /// 行背景色 `0xRRGGBB`（`-1` = 无）。
    pub back_color: i32,
    /// 行单调序号（删除/重排时保持稳定身份）。
    pub serial: i64,
    /// 段序列（顺序拼接即行可见文本）。
    pub segments: Vec<DisplaySegmentWire>,
    /// 行内按钮命中区间。
    pub buttons: Vec<DisplayButtonWire>,
    /// 行内图片列表。
    pub images: Vec<DisplayImageWire>,
}

impl DisplayLineWire {
    pub(crate) fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u16(self.flags);
        out.put_u8(self.alignment);
        out.put_i32(self.back_color);
        out.put_i64(self.serial);
        put_seq_len(out, self.segments.len(), "segments")?;
        for s in &self.segments {
            s.encode_into(out)?;
        }
        put_seq_len(out, self.buttons.len(), "buttons")?;
        for b in &self.buttons {
            b.encode_into(out)?;
        }
        put_seq_len(out, self.images.len(), "images")?;
        for img in &self.images {
            img.encode_into(out)?;
        }
        Ok(())
    }

    pub(crate) fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let flags = r.read_u16()?;
        let alignment = r.read_u8()?;
        let back_color = r.read_i32()?;
        let serial = r.read_i64()?;
        let n_seg = r.read_u32()?;
        let mut segments = Vec::with_capacity((n_seg as usize).min(1024));
        for _ in 0..n_seg {
            segments.push(DisplaySegmentWire::decode_from(r)?);
        }
        let n_btn = r.read_u32()?;
        let mut buttons = Vec::with_capacity((n_btn as usize).min(1024));
        for _ in 0..n_btn {
            buttons.push(DisplayButtonWire::decode_from(r)?);
        }
        let n_img = r.read_u32()?;
        let mut images = Vec::with_capacity((n_img as usize).min(1024));
        for _ in 0..n_img {
            images.push(DisplayImageWire::decode_from(r)?);
        }
        Ok(Self {
            flags,
            alignment,
            back_color,
            serial,
            segments,
            buttons,
            images,
        })
    }
}

/// 当前自动按钮选项快照（壳层快捷键/数字直接提交使用）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisplayOptionWire {
    /// 选项标签（UTF-16）。
    pub label: Text,
    /// 值种类（0 int / 1 str）。
    pub value_kind: u8,
    /// 整数值。
    pub int_value: i64,
    /// 字符串值（UTF-16）。
    pub str_value: Text,
    /// 世代号。
    pub generation: i64,
    /// 分组号。
    pub group_id: i32,
    /// 颜色 `0xRRGGBB`（`-1` = 默认）。
    pub color_rgb: i32,
}

impl DisplayOptionWire {
    pub(crate) fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        put_text(out, &self.label)?;
        out.put_u8(self.value_kind);
        out.put_i64(self.int_value);
        put_text(out, &self.str_value)?;
        out.put_i64(self.generation);
        out.put_i32(self.group_id);
        out.put_i32(self.color_rgb);
        Ok(())
    }

    pub(crate) fn decode_from(r: &mut Reader<'_>) -> Result<Self, WireError> {
        Ok(Self {
            label: r.read_text_vec()?,
            value_kind: r.read_u8()?,
            int_value: r.read_i64()?,
            str_value: r.read_text_vec()?,
            generation: r.read_i64()?,
            group_id: r.read_i32()?,
            color_rgb: r.read_i32()?,
        })
    }
}

/// 输入形态：0 无交互取值（运行/超时/无输入 Void）。
pub const INPUT_KIND_NONE: u8 = 0;
/// 输入形态：1 任意键或回车确认。
pub const INPUT_KIND_ANY_KEY: u8 = 1;
/// 输入形态：2 整数输入（INPUT/TINPUT）。
pub const INPUT_KIND_INT: u8 = 2;
/// 输入形态：3 字符串输入（INPUTS/TINPUTS）。
pub const INPUT_KIND_STR: u8 = 3;
/// 输入形态：4 通用等键或鼠标点击区。
pub const INPUT_KIND_KEY: u8 = 4;

/// `input_flags` 位：本次输入等待为 `FORCEWAIT`（`stop_mes_skip=true`，停止自动跳过）。
/// C# `FunctionIdentifier.cs:775-777`、`EmueraConsole.cs:1502-1507`。
pub const INPUT_FLAG_STOP_MES_SKIP: u8 = 4;

/// `OP_SESSION_DISPLAY` 回复载荷：会话状态 + 等待信息 + 当前完整屏幕行 + 样式与选项 + 输入形态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SessionDisplayReply {
    /// 会话状态码（0 Title / 1 Initialize / 2 Running / 3 WaitInput / 4 Finished / 5 Fault）。
    pub state: u8,
    /// 会话等待种类（0 None / 1 Input / 2 Time / 3 OpeningMenu）。
    pub wait_kind: u8,
    /// 会话是否已结束且有返回值。
    pub has_value: u8,
    /// 当前样式标志位（与段 `style_mask`/`font_style` 同一套位序）：
    /// bit0 bold / bit1 italic / bit2 strike / bit3 underline。
    pub style_flags: u8,
    /// 当前对齐（0 左 / 1 中 / 2 右）。
    pub alignment: u8,
    /// 当前前景色 `0xRRGGBB`（`-1` = 默认）。
    pub fore_color: i32,
    /// 当前背景色 `0xRRGGBB`（`-1` = 默认）。
    pub back_color: i32,
    /// 控制台词字符列宽。
    pub client_width: i32,
    /// Time 等待截止时钟毫秒（其余为 0）。
    pub wait_until_ms: u64,
    /// 会话累计执行语句数。
    pub executed: u64,
    /// 会话 Finished 返回值。
    pub finished_value: i64,
    /// 累计删除行数（壳层行表对齐校验用）。
    pub deleted_lines: u64,
    /// 按钮世代。
    pub generation: i64,
    /// 当前字体名（UTF-16）。
    pub font_name: Text,
    /// 显示行（已含尚未换行的 pending 尾行）。
    pub lines: Vec<DisplayLineWire>,
    /// 当前自动按钮选项。
    pub options: Vec<DisplayOptionWire>,
    /// 输入形态（`INPUT_KIND_*`）。
    pub input_kind: u8,
    /// 输入标志：`INPUT_FLAG_MACRO`（bit0）/ `INPUT_FLAG_HAS_DEF`（bit1）/
    /// `INPUT_FLAG_STOP_MES_SKIP`（bit2）组合。
    pub input_flags: u8,
    /// 输入限时毫秒（0 = 不限时）。
    pub input_timeout_ms: u64,
    /// 整数默认值（`INPUT_KIND_INT` 时有效）。
    pub input_def: i64,
    /// 控制台文本框当前文本（UTF-16）。
    pub text_box: Text,
}

impl SessionDisplayReply {
    /// 编码载荷到 `out`。
    pub fn encode_into<O: WireOut + ?Sized>(&self, out: &mut O) -> Result<(), WireError> {
        out.put_u8(self.state);
        out.put_u8(self.wait_kind);
        out.put_u8(self.has_value);
        out.put_u8(self.style_flags);
        out.put_u8(self.alignment);
        out.put_i32(self.fore_color);
        out.put_i32(self.back_color);
        out.put_i32(self.client_width);
        out.put_u64(self.wait_until_ms);
        out.put_u64(self.executed);
        out.put_i64(self.finished_value);
        out.put_u64(self.deleted_lines);
        out.put_i64(self.generation);
        put_text(out, &self.font_name)?;
        put_seq_len(out, self.lines.len(), "lines")?;
        for l in &self.lines {
            l.encode_into(out)?;
        }
        put_seq_len(out, self.options.len(), "options")?;
        for o in &self.options {
            o.encode_into(out)?;
        }
        out.put_u8(self.input_kind);
        out.put_u8(self.input_flags);
        out.put_u64(self.input_timeout_ms);
        out.put_i64(self.input_def);
        put_text(out, &self.text_box)?;
        Ok(())
    }

    /// 编码成载荷字节。
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut out = Vec::new();
        self.encode_into(&mut out)?;
        Ok(out)
    }

    /// 解码载荷。
    pub fn decode(buf: &[u8]) -> Result<Self, WireError> {
        let mut r = Reader::new(buf);
        let state = r.read_u8()?;
        let wait_kind = r.read_u8()?;
        let has_value = r.read_u8()?;
        let style_flags = r.read_u8()?;
        let alignment = r.read_u8()?;
        let fore_color = r.read_i32()?;
        let back_color = r.read_i32()?;
        let client_width = r.read_i32()?;
        let wait_until_ms = r.read_u64()?;
        let executed = r.read_u64()?;
        let finished_value = r.read_i64()?;
        let deleted_lines = r.read_u64()?;
        let generation = r.read_i64()?;
        let font_name = r.read_text_vec()?;
        let n_lines = r.read_u32()?;
        let mut lines = Vec::with_capacity((n_lines as usize).min(4096));
        for _ in 0..n_lines {
            lines.push(DisplayLineWire::decode_from(&mut r)?);
        }
        let n_opts = r.read_u32()?;
        let mut options = Vec::with_capacity((n_opts as usize).min(1024));
        for _ in 0..n_opts {
            options.push(DisplayOptionWire::decode_from(&mut r)?);
        }
        let input_kind = r.read_u8()?;
        let input_flags = r.read_u8()?;
        let input_timeout_ms = r.read_u64()?;
        let input_def = r.read_i64()?;
        let text_box = r.read_text_vec()?;
        r.finish()?;
        Ok(Self {
            state,
            wait_kind,
            has_value,
            style_flags,
            alignment,
            fore_color,
            back_color,
            client_width,
            wait_until_ms,
            executed,
            finished_value,
            deleted_lines,
            generation,
            font_name,
            lines,
            options,
            input_kind,
            input_flags,
            input_timeout_ms,
            input_def,
            text_box,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_display_roundtrip() {
        let reply = SessionDisplayReply {
            state: 3,
            wait_kind: 1,
            fore_color: -1,
            back_color: 0x001122,
            client_width: 199,
            lines: vec![DisplayLineWire {
                flags: 0b1011,
                back_color: -1,
                alignment: 1,
                serial: 42,
                segments: vec![DisplaySegmentWire {
                    text: "标题".encode_utf16().collect(),
                    fore_color: 0xFFFFFF,
                    style_mask: 1,
                    font_name: "黑体".encode_utf16().collect(),
                    kind: 0,
                    html_option: false as u8,
                }],
                buttons: vec![DisplayButtonWire {
                    start_col: 0,
                    end_col: 4,
                    value_kind: 1,
                    str_value: "start".encode_utf16().collect(),
                    label: "开始".encode_utf16().collect(),
                    text_start: 0,
                    text_end: 2,
                    ..Default::default()
                }],
                images: vec![DisplayImageWire {
                    src: "TW_title".encode_utf16().collect(),
                    h: 3500,
                    ..Default::default()
                }],
            }],
            options: vec![DisplayOptionWire {
                label: "[0]".encode_utf16().collect(),
                value_kind: 0,
                int_value: 0,
                ..Default::default()
            }],
            text_box: "草稿".encode_utf16().collect(),
            ..Default::default()
        };
        let bytes = reply.encode().unwrap();
        assert_eq!(SessionDisplayReply::decode(&bytes).unwrap(), reply);
    }

    #[test]
    fn button_text_span_roundtrip_and_unknown_sentinel() {
        let line = DisplayLineWire {
            segments: vec![DisplaySegmentWire {
                text: "请选择继续继续".encode_utf16().collect(),
                ..Default::default()
            }],
            buttons: vec![
                DisplayButtonWire {
                    start_col: 4,
                    end_col: 8,
                    label: "继续".encode_utf16().collect(),
                    text_start: 7,
                    text_end: 9,
                    ..Default::default()
                },
                DisplayButtonWire {
                    start_col: 0,
                    end_col: 2,
                    label: "继续".encode_utf16().collect(),
                    text_start: -1,
                    text_end: -1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let mut bytes = Vec::new();
        line.encode_into(&mut bytes).unwrap();
        let mut r = Reader::new(&bytes);
        let back = DisplayLineWire::decode_from(&mut r).unwrap();
        r.finish().unwrap();
        assert_eq!(back, line);
        assert_eq!((back.buttons[0].text_start, back.buttons[0].text_end), (7, 9));
        assert_eq!((back.buttons[1].text_start, back.buttons[1].text_end), (-1, -1));
        // 新字段在 color_rgb 之后、下一块（images 计数）之前：单按钮行末 12 字节 = text_start i32 LE | text_end i32 LE | images.len u32。
        let only = DisplayLineWire {
            buttons: vec![line.buttons[0].clone()],
            ..Default::default()
        };
        let mut b2 = Vec::new();
        only.encode_into(&mut b2).unwrap();
        let n = b2.len();
        assert_eq!(&b2[n - 12..n - 8], &7i32.to_le_bytes());
        assert_eq!(&b2[n - 8..n - 4], &9i32.to_le_bytes());
        assert_eq!(&b2[n - 4..n], &0u32.to_le_bytes());
    }
}
