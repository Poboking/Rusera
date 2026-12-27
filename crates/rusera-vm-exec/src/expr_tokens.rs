//! W26-L4：`core/expr/Token.kt` 等价移植 + `core/expr/Operator.kt` 文本反查补全。
//!
//! 语义锚：
//! - `expr/Token.kt:26-43`（ExprTokenKind 14 态）、`:45-68`（ExprToken）、
//!   `:71-91`（TermEndWith 位标志）、`:94-98`（ArgsEndWith）。
//! - `expr/Operator.kt:15-46`（OperatorCode 位编码枚举）、`:64-99`（文本字典）、
//!   `:108-139`（C# 枚举名反查）、`:141-142`（编码→文本）。
//!
//! 说明：`OperatorCode` 的位值枚举与 `is_unary/is_binary/is_ternary/priority` 谓词已由
//! `rusera-vm-tables/src/generated/enums.rs` 从 Kotlin 注册表生成（见 `Operator.kt:48-54`），
//! 本模块只补 Kotlin 侧的「源码符号文本 / C# 枚举名 ↔ 编码」双向字典（`Operator.kt:64-142`）。
//! `ExprToken.form`（FORM_STRING 专有 StrForm 载荷）依赖 `core.lexer.StrForm`，Rust 侧词法
//! 由 erbc 编译器/IR 承担，运行期表达式树走 `rusera-vm-ir`，故该字段不移植（TODO(verify)：
//! 若后续在 exec 内补运行期表达式解析器，再以 IR FormPiece 接上）。
//!
//! L35-P3-1 复核（2026-12-27）：全仓 `rg` 零生产调用方（`tools/erbcc-rs` 的同名词法标识符是
//! 独立 crate 自己的类型，不依赖本模块）；本模块仅作 Kotlin `Operator.kt` 文本表的测试锁，
//! `lib.rs` 以 `#[cfg(test)] mod expr_tokens;` 收敛并撤公开导出。
use rusera_vm_tables::OperatorCode;

/// 表达式词法 Token 种类。锚：`expr/Token.kt:26-43`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExprTokenKind {
    IntLiteral,
    /// 浮点字面量（4.981 升版；见 [`ExprToken::float_value`]）。
    FloatLiteral,
    StrLiteral,
    FormString,
    Identifier,
    Operator,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Colon,
    At,
    Dot,
    Eol,
}

/// 表达式解析器消费的 Token 模型。锚：`expr/Token.kt:45-68`。
#[derive(Clone, Debug, PartialEq)]
pub struct ExprToken {
    pub kind: ExprTokenKind,
    pub text: String,
    pub int_value: i64,
    pub line: i32,
    pub col: i32,
    /// FLOAT_LITERAL 专有：词法器 `Token.Float` 数值（`0.7` / `1.5e3`）。
    pub float_value: f64,
}

impl ExprToken {
    pub fn new(kind: ExprTokenKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            int_value: 0,
            line: -1,
            col: -1,
            float_value: 0.0,
        }
    }

    /// 行尾/流尾 token（`ExprToken.EOL`；`expr/Token.kt:66`）。
    pub fn eol() -> Self {
        Self::new(ExprTokenKind::Eol, "")
    }
}

/// 表达式解析的终止符集合（位标志）。锚：`expr/Token.kt:71-91`；spec `TermEndWith.cs:3-17`。
pub mod term_end_with {
    pub const NONE: i32 = 0;
    pub const EOL: i32 = 1;
    pub const COMMA: i32 = 2;
    pub const RIGHT_PARENTHESIS: i32 = 4;
    pub const RIGHT_BRACKET: i32 = 8;
    pub const ASSIGNMENT: i32 = 16;
    pub const KEY_WORD_PX: i32 = 32;
    pub const RIGHT_PARENTHESIS_COMMA: i32 = 6;
    pub const RIGHT_BRACKET_COMMA: i32 = 10;
    pub const COMMA_ASSIGNMENT: i32 = 18;
    pub const RIGHT_PARENTHESIS_COMMA_ASSIGNMENT: i32 = 22;
    pub const RIGHT_BRACKET_COMMA_ASSIGNMENT: i32 = 26;
    /// `Comma or KeyWordPx` = 34（SP_PRINT_IMG/SP_PRINT_SHAPE 尺寸参数位裸字面量；
    /// spec `ArgumentParser.cs:57,124`）。锚：`expr/Token.kt:85-90`。
    pub const COMMA_KEY_WORD_PX: i32 = 34;
}

/// 参数列表的终止方式。锚：`expr/Token.kt:94-98`；spec `ArgsEndWith.cs:3-9`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArgsEndWith {
    Eol,
    RightParenthesis,
    RightBracket,
}

/// 运算符源码文本 → 编码（插入顺序与原版一致）。
/// 锚：`expr/Operator.kt:64-99`；spec `OperatorManager.cs:7-113`。
///
/// 注意：原版文本表不含 `/`、`%`、`==`（由词法器直接构造，`LexicalAnalyzer.cs:426-433`），
/// Kotlin 侧补这三条仅作源码文本反查，与词法器口径不冲突（`expr/Operator.kt:68-72`）。
pub fn operator_from_text(text: &str) -> Option<OperatorCode> {
    Some(match text {
        "+" => OperatorCode::PLUS,
        "-" => OperatorCode::MINUS,
        "*" => OperatorCode::MULT,
        "/" => OperatorCode::DIV,
        "%" => OperatorCode::MOD,
        ">" => OperatorCode::GREATER,
        "<" => OperatorCode::LESS,
        ">=" => OperatorCode::GREATER_EQUAL,
        "<=" => OperatorCode::LESS_EQUAL,
        "!=" => OperatorCode::NOT_EQUAL,
        "==" => OperatorCode::EQUAL,
        "&&" => OperatorCode::AND,
        "||" => OperatorCode::OR,
        "^^" => OperatorCode::XOR,
        "!&" => OperatorCode::NAND,
        "!|" => OperatorCode::NOR,
        "&" => OperatorCode::BIT_AND,
        "|" => OperatorCode::BIT_OR,
        "!" => OperatorCode::NOT,
        "^" => OperatorCode::BIT_XOR,
        "~" => OperatorCode::BIT_NOT,
        "?" => OperatorCode::TERNARY_A,
        "#" => OperatorCode::TERNARY_B,
        ">>" => OperatorCode::RIGHT_SHIFT,
        "<<" => OperatorCode::LEFT_SHIFT,
        "++" => OperatorCode::INCREMENT,
        "--" => OperatorCode::DECREMENT,
        "=" => OperatorCode::ASSIGNMENT,
        "'=" => OperatorCode::ASSIGNMENT_STR,
        _ => return None,
    })
}

/// C# 原版枚举名 → 编码（供 lexer adapter：`core.lexer` 的 Token.Operator.text 即原版枚举名）。
/// 锚：`expr/Operator.kt:108-139`。
pub fn operator_from_csharp_name(name: &str) -> Option<OperatorCode> {
    Some(match name {
        "Plus" => OperatorCode::PLUS,
        "Minus" => OperatorCode::MINUS,
        "Mult" => OperatorCode::MULT,
        "Div" => OperatorCode::DIV,
        "Mod" => OperatorCode::MOD,
        "Equal" => OperatorCode::EQUAL,
        "Greater" => OperatorCode::GREATER,
        "Less" => OperatorCode::LESS,
        "GreaterEqual" => OperatorCode::GREATER_EQUAL,
        "LessEqual" => OperatorCode::LESS_EQUAL,
        "NotEqual" => OperatorCode::NOT_EQUAL,
        "Increment" => OperatorCode::INCREMENT,
        "Decrement" => OperatorCode::DECREMENT,
        "And" => OperatorCode::AND,
        "Or" => OperatorCode::OR,
        "Xor" => OperatorCode::XOR,
        "Nand" => OperatorCode::NAND,
        "Nor" => OperatorCode::NOR,
        "BitAnd" => OperatorCode::BIT_AND,
        "BitOr" => OperatorCode::BIT_OR,
        "BitXor" => OperatorCode::BIT_XOR,
        "Not" => OperatorCode::NOT,
        "BitNot" => OperatorCode::BIT_NOT,
        "RightShift" => OperatorCode::RIGHT_SHIFT,
        "LeftShift" => OperatorCode::LEFT_SHIFT,
        "Ternary_a" => OperatorCode::TERNARY_A,
        "Ternary_b" => OperatorCode::TERNARY_B,
        "Assignment" => OperatorCode::ASSIGNMENT,
        "AssignmentStr" => OperatorCode::ASSIGNMENT_STR,
        _ => return None,
    })
}

/// 编码 → 源码符号文本（字典首个值匹配项；NULL 不在字典 → 空串）。
/// 锚：`expr/Operator.kt:141-142`。
pub fn operator_to_string(op: OperatorCode) -> &'static str {
    match op {
        OperatorCode::PLUS => "+",
        OperatorCode::MINUS => "-",
        OperatorCode::MULT => "*",
        OperatorCode::DIV => "/",
        OperatorCode::MOD => "%",
        OperatorCode::GREATER => ">",
        OperatorCode::LESS => "<",
        OperatorCode::GREATER_EQUAL => ">=",
        OperatorCode::LESS_EQUAL => "<=",
        OperatorCode::NOT_EQUAL => "!=",
        OperatorCode::EQUAL => "==",
        OperatorCode::AND => "&&",
        OperatorCode::OR => "||",
        OperatorCode::XOR => "^^",
        OperatorCode::NAND => "!&",
        OperatorCode::NOR => "!|",
        OperatorCode::BIT_AND => "&",
        OperatorCode::BIT_OR => "|",
        OperatorCode::NOT => "!",
        OperatorCode::BIT_XOR => "^",
        OperatorCode::BIT_NOT => "~",
        OperatorCode::TERNARY_A => "?",
        OperatorCode::TERNARY_B => "#",
        OperatorCode::RIGHT_SHIFT => ">>",
        OperatorCode::LEFT_SHIFT => "<<",
        OperatorCode::INCREMENT => "++",
        OperatorCode::DECREMENT => "--",
        OperatorCode::ASSIGNMENT => "=",
        OperatorCode::ASSIGNMENT_STR => "'=",
        OperatorCode::NULL => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// Kotlin `expr/Operator.kt:64-99` 文本字典的 29 个非 NULL 项（唯一真值表）。
    const OPERATOR_TEXTS: [&str; 29] = [
        "+", "-", "*", "/", "%", ">", "<", ">=", "<=", "!=", "==", "&&", "||", "^^", "!&", "!|",
        "&", "|", "!", "^", "~", "?", "#", ">>", "<<", "++", "--", "=", "'=",
    ];

    /// Kotlin `expr/Operator.kt:108-139` C# 枚举名反查表的 29 个键（与文本表一一对应同一组编码）。
    const CSHARP_NAMES: [&str; 29] = [
        "Plus", "Minus", "Mult", "Div", "Mod", "Equal", "Greater", "Less", "GreaterEqual",
        "LessEqual", "NotEqual", "Increment", "Decrement", "And", "Or", "Xor", "Nand", "Nor",
        "BitAnd", "BitOr", "BitXor", "Not", "BitNot", "RightShift", "LeftShift", "Ternary_a",
        "Ternary_b", "Assignment", "AssignmentStr",
    ];

    #[test]
    fn term_end_with_constants_are_consistent_bit_flags() {
        use term_end_with::*;
        let singles = [EOL, COMMA, RIGHT_PARENTHESIS, RIGHT_BRACKET, ASSIGNMENT, KEY_WORD_PX];
        let mut seen = 0;
        for bit in singles {
            assert_eq!(bit.count_ones(), 1, "single flag {bit:#x} must be one bit");
            assert_eq!(seen & bit, 0, "single flags must be distinct");
            seen |= bit;
        }
        assert_eq!(NONE, 0);
        // 复合终止符是单标志的组合值，不是各自独立的魔数。
        assert_eq!(RIGHT_PARENTHESIS_COMMA, RIGHT_PARENTHESIS | COMMA);
        assert_eq!(RIGHT_BRACKET_COMMA, RIGHT_BRACKET | COMMA);
        assert_eq!(COMMA_ASSIGNMENT, COMMA | ASSIGNMENT);
        assert_eq!(RIGHT_PARENTHESIS_COMMA_ASSIGNMENT, RIGHT_PARENTHESIS | COMMA | ASSIGNMENT);
        assert_eq!(RIGHT_BRACKET_COMMA_ASSIGNMENT, RIGHT_BRACKET | COMMA | ASSIGNMENT);
        assert_eq!(COMMA_KEY_WORD_PX, COMMA | KEY_WORD_PX);
        // 组合值彼此不同，且都落在六个单标志的并集内（无越界位）。
        let combos = [
            RIGHT_PARENTHESIS_COMMA, RIGHT_BRACKET_COMMA, COMMA_ASSIGNMENT,
            RIGHT_PARENTHESIS_COMMA_ASSIGNMENT, RIGHT_BRACKET_COMMA_ASSIGNMENT, COMMA_KEY_WORD_PX,
        ];
        assert_eq!(combos.iter().collect::<HashSet<_>>().len(), combos.len());
        for c in combos {
            assert_eq!(c & !seen, 0, "combo {c:#x} uses undefined bit");
        }
    }

    #[test]
    fn expr_token_constructors_preserve_payload_and_defaults() {
        let eol = ExprToken::eol();
        assert_eq!(eol.kind, ExprTokenKind::Eol);
        assert_eq!(eol.text, "");
        assert_eq!((eol.int_value, eol.line, eol.col), (0, -1, -1));
        assert!(eol.float_value == 0.0 && eol.float_value.is_sign_positive());
        let mut t = ExprToken::new(ExprTokenKind::FloatLiteral, "1.5e3");
        t.float_value = 1500.0;
        t.int_value = 7;
        t.line = 12;
        t.col = 3;
        assert_eq!(t.kind, ExprTokenKind::FloatLiteral);
        assert_eq!(t.text, "1.5e3");
        assert_eq!((t.int_value, t.line, t.col, t.float_value), (7, 12, 3, 1500.0));
        // 词法器各 token 种类必须两两不同（尤其 EOL 与字面量/标识符不可混判）。
        let kinds = [
            ExprTokenKind::IntLiteral, ExprTokenKind::FloatLiteral, ExprTokenKind::StrLiteral,
            ExprTokenKind::FormString, ExprTokenKind::Identifier, ExprTokenKind::Operator,
            ExprTokenKind::LParen, ExprTokenKind::RParen, ExprTokenKind::LBracket,
            ExprTokenKind::RBracket, ExprTokenKind::Comma, ExprTokenKind::Colon,
            ExprTokenKind::At, ExprTokenKind::Dot, ExprTokenKind::Eol,
        ];
        assert_eq!(kinds.iter().collect::<HashSet<_>>().len(), kinds.len());
        assert_ne!(ExprToken::eol().kind, ExprToken::new(ExprTokenKind::Identifier, "").kind);
    }

    #[test]
    fn every_operator_text_roundtrips_and_csharp_names_cover_same_codes() {
        let mut from_text = HashSet::new();
        for text in OPERATOR_TEXTS {
            let op = operator_from_text(text).unwrap_or_else(|| panic!("missing source text {text}"));
            assert!(from_text.insert(op), "two texts decode to one operator code: {text}");
            assert_eq!(operator_to_string(op), text, "roundtrip {text}");
        }
        // 29 个源码符号各自映射到唯一编码，且编码→文本按字典首个值精确还原。
        assert_eq!(from_text.len(), OPERATOR_TEXTS.len());
        assert_eq!(operator_from_text("not-an-op"), None);
        assert_eq!(operator_from_text("Equal"), None, "C# 枚举名不是源码符号");
        assert_eq!(operator_from_text(""), None);
        assert_eq!(operator_to_string(OperatorCode::NULL), "");

        let mut from_csharp = HashSet::new();
        for name in CSHARP_NAMES {
            let op = operator_from_csharp_name(name)
                .unwrap_or_else(|| panic!("missing C# enum name {name}"));
            assert!(from_csharp.insert(op), "two C# names decode to one operator code: {name}");
        }
        assert_eq!(from_csharp, from_text, "文本表与 C# 名表必须覆盖同一组 29 个 OperatorCode");
        assert_eq!(operator_from_csharp_name("Nope"), None);
        assert_eq!(operator_from_csharp_name("plus"), None, "C# 枚举名反查区分大小写");
        assert_eq!(operator_from_csharp_name("+"), None);
    }

    #[test]
    fn operator_code_bits_and_predicates_match_kotlin_registry() {
        assert_eq!(OperatorCode::PLUS.value(), 0x30180);
        assert_eq!(OperatorCode::ASSIGNMENT_STR.value(), 0x2FE);
        assert!(OperatorCode::TERNARY_A.is_ternary());
        assert!(OperatorCode::TERNARY_B.is_ternary());
        assert!(OperatorCode::INCREMENT.is_unary());
        assert!(OperatorCode::DECREMENT.is_unary());
        assert!(OperatorCode::AND.is_binary());
        assert_eq!(OperatorCode::GREATER.priority(), 0x65);
        // 对文本表每个编码校验：谓词组合与角色一致（赋值类=纯赋值不带一元/二元/三元角色；
        // 其余每个运算符至少属于一元/二元/三元之一；三元两符号互斥）。
        let mut roleless = Vec::new();
        for text in OPERATOR_TEXTS {
            let op = operator_from_text(text).unwrap();
            let roles = [op.is_unary(), op.is_binary(), op.is_ternary()].iter().filter(|b| **b).count();
            if roles == 0 {
                roleless.push((text, op));
            }
            assert!(!(op.is_unary() && op.is_ternary()), "{text} both unary and ternary");
        }
        assert_eq!(
            roleless.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
            vec!["=", "'="],
            "只有赋值号没有 unary/binary/ternary 角色谓词"
        );
        for (_, op) in roleless {
            assert!(matches!(op, OperatorCode::ASSIGNMENT | OperatorCode::ASSIGNMENT_STR));
        }
    }
}