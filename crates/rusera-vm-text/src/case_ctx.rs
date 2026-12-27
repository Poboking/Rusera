//! JDK 17 词边界状态机（`sun.text.RuleBasedBreakIterator`，WordBreakIteratorData）与
//! cased 集合，供 `String.lowercase()` 的 `Final_Sigma` 上下文规则使用。
//!
//! 语义权威：JDK 17 `java.lang.ConditionalSpecialCasing` 的
//! `isFinalCased(src, index, locale)` 与 `sun.text.RuleBasedBreakIterator` 的
//! `handleNext` / `handlePrevious` / `following` / `isBoundary`。
//! 注意：`isFinalCased` 调的是 `BreakIterator.isBoundary(i)`，其实现是
//! `following(i - 1) == i` 并带 `cachedLastKnownBreak` 与游标副作用；对某些串
//! （例如 `"]" + 代理对 + "Σ"`）`isBoundary` 与正向 `next()` 分段并不一致，JDK 17
//! 实测 `"\\uD801\\uDC28\\u03A3".toLowerCase()` 得 `ς`，但前置 `']'` 后得 `σ`。
//! 因此本模块逐行移植 `following`/`handlePrevious`/`handleNext`/`isBoundary` 并保留
//! 这些副作用，而不是用"数学上正确"的分段替代。
//!
//! 三张表由 JDK 17 反射导出（生成器 `data/gen/WordBreakTablesProbe.java`）：
//! - `data/jdk17_cased_ranges.tsv`：`ConditionalSpecialCasing.isCased`
//! - `data/jdk17_wordbreak_tables.tsv`：正向/反向状态表、终态位、lookahead 位
//! - `data/jdk17_wordbreak_cats.tsv`：码点 → 词边界类别（含 IGNORE=-1）

use crate::units::{char_count, code_point_at, code_point_before};
use std::sync::OnceLock;

const CASED_TSV: &str = include_str!("../data/jdk17_cased_ranges.tsv");
const WB_TABLES_TSV: &str = include_str!("../data/jdk17_wordbreak_tables.tsv");
const WB_CATS_TSV: &str = include_str!("../data/jdk17_wordbreak_cats.tsv");

const START_STATE: usize = 1;
const STOP_STATE: usize = 0;
const IGNORE_CAT: i32 = -1;
/// `CharacterIterator.DONE` / `BreakIterator.DONE`。
const DONE: i32 = -1;
/// `CharacterIterator.DONE` 作为 UTF-16 码元返回时的值（`'\uFFFF'`）。
const DONE_CHAR: i32 = 0xFFFF;

struct Tables {
    cased: Vec<(u32, u32)>,
    /// `(start, end, cat)`，闭区间，按 start 升序；cat = -1 表示 IGNORE。
    categories: Vec<(u32, u32, i32)>,
    num_categories: usize,
    end_states: Vec<bool>,
    /// 已断言全为 false（词表不含 lookahead 状态）；保留以便将来换表时自查。
    _lookahead_states: Vec<bool>,
    state_table: Vec<u16>,
    backwards_table: Vec<u16>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(load)
}

fn load() -> Tables {
    let mut cased = Vec::new();
    for line in CASED_TSV.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let start = u32::from_str_radix(cols.next().expect("cased start"), 16).expect("cased start hex");
        let end = u32::from_str_radix(cols.next().expect("cased end"), 16).expect("cased end hex");
        cased.push((start, end));
    }

    let mut categories = Vec::new();
    for line in WB_CATS_TSV.lines() {
        if line.is_empty() || line.starts_with('#') || line.starts_with("start\t") {
            continue;
        }
        let mut cols = line.split('\t');
        let start = u32::from_str_radix(cols.next().expect("cat start"), 16).expect("cat start hex");
        let end = u32::from_str_radix(cols.next().expect("cat end"), 16).expect("cat end hex");
        let cat = cols.next().expect("cat value").parse::<i32>().expect("cat int");
        categories.push((start, end, cat));
    }

    let mut num_categories = 0usize;
    let mut end_states: Vec<bool> = Vec::new();
    let mut lookahead_states: Vec<bool> = Vec::new();
    let mut state_table: Vec<u16> = Vec::new();
    let mut backwards_table: Vec<u16> = Vec::new();
    let mut state_count = 0usize;
    for line in WB_TABLES_TSV.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        match cols[0] {
            "states" => state_count = cols[1].parse().expect("states"),
            "categories" => num_categories = cols[1].parse().expect("categories"),
            "endStates" => {
                end_states = cols[1..].iter().map(|v| *v == "1").collect();
            }
            "lookaheadStates" => {
                lookahead_states = cols[1..].iter().map(|v| *v == "1").collect();
            }
            "backwardsStates" => {
                backwards_table = cols[1..].iter().map(|v| v.parse::<u16>().expect("backwards value")).collect();
            }
            "state" => {}
            s => {
                let state = s.parse::<usize>().expect("state row state");
                let cat = cols[1].parse::<usize>().expect("state row cat");
                let next = cols[2].parse::<u16>().expect("state row next");
                let idx = state * num_categories + cat;
                if state_table.len() <= idx {
                    state_table.resize(idx + 1, 0);
                }
                state_table[idx] = next;
            }
        }
    }

    assert!(!cased.is_empty(), "empty cased table");
    assert!(!categories.is_empty(), "empty word-break categories");
    assert!(state_count > 0 && num_categories > 0, "empty word-break tables");
    assert!(
        categories
            .iter()
            .all(|&(_, _, cat)| cat == -1 || (cat >= 0 && (cat as usize) < num_categories)),
        "word-break category out of 0..num_categories"
    );
    assert_eq!(end_states.len(), state_count, "endStates length");
    assert_eq!(lookahead_states.len(), state_count, "lookaheadStates length");
    assert!(lookahead_states.iter().all(|v| !v), "word-break table unexpectedly uses lookahead states");
    assert_eq!(state_table.len(), state_count * num_categories, "stateTable length");
    // JDK 的反向表只有 15 个状态（15 × 22 = 330），比正向表的 20 状态少；按 JDK 原样按
    // `state * numCategories + category` 索引。
    assert!(!backwards_table.is_empty(), "empty backwardsStateTable");
    assert_eq!(backwards_table.len() % num_categories, 0, "backwardsStateTable rows");

    Tables { cased, categories, num_categories, end_states, _lookahead_states: lookahead_states, state_table, backwards_table }
}

/// JDK `ConditionalSpecialCasing.isCased`：码点是否计为 cased。
pub fn is_cased(cp: u32) -> bool {
    let t = tables();
    let i = t.cased.partition_point(|r| r.1 < cp);
    i < t.cased.len() && t.cased[i].0 <= cp
}

/// JDK `RuleBasedBreakIterator.lookupCategory`（IGNORE = -1）。
fn lookup_category(cp: i32) -> i32 {
    let t = tables();
    if cp < 0 || cp > 0x10FFFF {
        return 0;
    }
    let cp = cp as u32;
    let i = t.categories.partition_point(|r| r.1 < cp);
    if i < t.categories.len() && t.categories[i].0 <= cp {
        t.categories[i].2
    } else {
        0
    }
}

fn is_high(u: u16) -> bool {
    (0xD800..=0xDBFF).contains(&u)
}

fn is_low(u: u16) -> bool {
    (0xDC00..=0xDFFF).contains(&u)
}

fn to_code_point(high: u16, low: u16) -> i32 {
    (((high as i32) - 0xD800) << 10) + ((low as i32) - 0xDC00) + 0x10000
}

/// `sun.text.RuleBasedBreakIterator` 的实例状态（text 游标 + `cachedLastKnownBreak`）。
/// 每次 `isFinalCased` 新建一个（与 JDK 一致）。
struct JdkWordIterator<'a> {
    units: &'a [u16],
    pos: usize,
    cached: i32,
}

impl<'a> JdkWordIterator<'a> {
    fn new(units: &'a [u16]) -> Self {
        JdkWordIterator { units, pos: 0, cached: DONE }
    }

    /// `getCurrent()`：当前码点；越界返回 `DONE_CHAR`。
    fn get_current(&self) -> i32 {
        if self.pos >= self.units.len() {
            return DONE_CHAR;
        }
        let c1 = self.units[self.pos];
        if is_high(c1) && self.pos + 1 < self.units.len() {
            let c2 = self.units[self.pos + 1];
            if is_low(c2) {
                return to_code_point(c1, c2);
            }
        }
        c1 as i32
    }

    /// `getCurrentCodePointCount()`：当前码点占几个 UTF-16 单元。
    fn current_code_point_count(&self) -> usize {
        if self.pos < self.units.len() {
            let c1 = self.units[self.pos];
            if is_high(c1) && self.pos + 1 < self.units.len() && is_low(self.units[self.pos + 1]) {
                return 2;
            }
        }
        1
    }

    /// `getPrevious()`：退一个码点并返回；到开头返回 `DONE_CHAR`、游标不动。
    fn get_previous(&mut self) -> i32 {
        if self.pos == 0 {
            return DONE_CHAR;
        }
        self.pos -= 1;
        let c2 = self.units[self.pos];
        if is_low(c2) && self.pos > 0 {
            let c1 = self.units[self.pos - 1];
            if is_high(c1) {
                self.pos -= 1;
                return to_code_point(c1, c2);
            }
        }
        c2 as i32
    }

    /// `getNext()`：前进一个码点并返回；到结尾/越过结尾返回 `DONE_CHAR`，
    /// 注意越过结尾时 JDK 不更新游标。
    fn get_next(&mut self) -> i32 {
        let index = self.pos;
        let end = self.units.len();
        if index == end {
            return DONE_CHAR;
        }
        let next_index = index + self.current_code_point_count();
        if next_index >= end {
            return DONE_CHAR;
        }
        self.pos = next_index;
        self.get_current()
    }

    /// `getNextIndex()`：`pos + cpCount`，夹到 end。
    fn next_index(&self) -> usize {
        (self.pos + self.current_code_point_count()).min(self.units.len())
    }

    /// `handleNext()`：从当前游标推进到下一个词边界并落游标。
    fn handle_next(&mut self) -> i32 {
        let t = tables();
        let end = self.units.len();
        if self.pos == end {
            return DONE;
        }
        let mut result = self.next_index();
        let mut state = START_STATE;
        let mut c = self.get_current();
        while c != DONE_CHAR && state != STOP_STATE {
            let category = lookup_category(c);
            if category != IGNORE_CAT {
                state = t.state_table[state * t.num_categories + category as usize] as usize;
            }
            if t.end_states[state] {
                result = self.next_index();
            }
            c = self.get_next();
        }
        self.pos = result;
        result as i32
    }

    /// `handlePrevious()`：按反向状态表回退到安全位置，带 JDK 原样的 `getNext` 修正。
    fn handle_previous(&mut self) -> i32 {
        let t = tables();
        let mut state = START_STATE;
        let mut category: i32 = 0;
        let mut last_category: i32 = 0;
        let mut c = self.get_current();
        while c != DONE_CHAR && state != STOP_STATE {
            last_category = category;
            category = lookup_category(c);
            if category != IGNORE_CAT {
                state = t.backwards_table[state * t.num_categories + category as usize] as usize;
            }
            c = self.get_previous();
        }
        if c != DONE_CHAR {
            if last_category != IGNORE_CAT {
                self.get_next();
                self.get_next();
            } else {
                self.get_next();
            }
        }
        self.pos as i32
    }

    /// `following(offset)`：返回 `offset` 之后第一个边界（严格大于 offset）。
    fn following(&mut self, offset: usize) -> i32 {
        self.pos = offset;
        if offset == 0 {
            self.cached = self.handle_next();
            return self.cached;
        }
        let mut result = self.cached;
        if result >= offset as i32 || result <= DONE {
            result = self.handle_previous();
        } else {
            self.pos = result as usize;
        }
        while result != DONE && result <= offset as i32 {
            result = self.handle_next();
        }
        self.cached = result;
        result
    }

    /// `isBoundary(offset)`：`following(offset - 1) == offset`（0 恒为边界）。
    fn is_boundary(&mut self, offset: usize) -> bool {
        if offset == 0 {
            true
        } else {
            self.following(offset - 1) == offset as i32
        }
    }
}

/// JDK `RuleBasedBreakIterator` 的正向分段（`next()` 序列），仅用于调试/自测。
/// `isFinalCased` 实际走的是 [`JdkWordIterator::is_boundary`] 的副作用路径。
#[cfg(test)]
pub fn word_boundaries(units: &[u16]) -> Vec<bool> {
    let len = units.len();
    let mut b = vec![false; len + 1];
    b[0] = true;
    if len == 0 {
        return b;
    }
    let mut it = JdkWordIterator::new(units);
    loop {
        let next = it.handle_next();
        if next == DONE {
            break;
        }
        b[next as usize] = true;
        if (next as usize) >= len {
            break;
        }
    }
    b
}

/// `Final_Sigma` 判定：`units[idx..]` 是 'Σ'（U+03A3），返回是否应落成 'ς'（U+03C2）。
///
/// 逐行对齐 JDK 17 `ConditionalSpecialCasing.isFinalCased`：新建 `BreakIterator`，
/// 向左扫到第一个 cased 码点（`isBoundary(i)` 为真即停），再向右扫到下一个边界，
/// 中间不得再出现 cased 码点。`isBoundary` 的所有状态副作用都保留。
pub fn final_sigma_in(units: &[u16], idx: usize) -> bool {
    let mut wb = JdkWordIterator::new(units);
    let len = units.len();
    let mut i = idx as i32;
    let mut ch: i32;
    while i >= 0 && !wb.is_boundary(i as usize) {
        let (cp, _) = code_point_before(units, i as usize);
        ch = cp;
        if is_cased(cp as u32) {
            let mut j = idx + char_count(code_point_at(units, idx));
            while j < len && !wb.is_boundary(j) {
                ch = code_point_at(units, j);
                if is_cased(ch as u32) {
                    return false;
                }
                j += char_count(ch);
            }
            return true;
        }
        i -= char_count(ch) as i32;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(units: &[u16]) -> Vec<(usize, usize)> {
        let b = word_boundaries(units);
        let mut out = Vec::new();
        let mut last = 0usize;
        for (i, &is_b) in b.iter().enumerate() {
            if is_b && i > 0 {
                out.push((last, i));
                last = i;
            }
        }
        out
    }

    #[test]
    fn word_boundaries_match_jdk17_state_table() {
        let units: Vec<u16> = vec![
            0x30FD, 0x2167, 0x0965, 0x066B, 0x009F, 0xFEFF, 0xD801, 0xDC00, 0x2160, 0x01F0,
            0xDB40, 0xDC01, 0x0660, 0x03A3, 0x206F, 0x093F, 0x0039, 0x2014, 0x309E, 0x00AD,
            0xF900,
        ];
        assert_eq!(
            segs(&units),
            vec![
                (0, 1), (1, 2), (2, 3), (3, 4), (4, 6), (6, 10), (10, 12), (12, 17),
                (17, 18), (18, 19), (19, 20), (20, 21),
            ]
        );
        assert!(!final_sigma_in(&units, 13), "Cf run before 0660 breaks the word: sigma is not final");
        let out = crate::case::lower_units(&units);
        assert_eq!(out[13], 0x03C3, "JDK oracle keeps U+03C3 here");
    }

    #[test]
    fn ignore_format_characters_follow_handle_next() {
        let s = |v: &[u16]| -> Vec<(usize, usize)> { segs(v) };
        assert_eq!(s(&[0x41, 0x00AD, 0x42]), vec![(0, 3)]);
        assert_eq!(s(&[0x41, 0x00AD]), vec![(0, 1), (1, 2)]);
        assert_eq!(s(&[0x41, 0x00AD, 0x31]), vec![(0, 1), (1, 2), (2, 3)]);
        assert_eq!(s(&[0x41, 0x00AD, 0x00AD, 0x42]), vec![(0, 1), (1, 2), (2, 3), (3, 4)]);
        assert_eq!(s(&[0x41, 0xDB40, 0xDC01, 0x42]), vec![(0, 1), (1, 3), (3, 4)]);
        assert_eq!(s(&[0x41, 0x206F, 0x42]), vec![(0, 3)]);
    }

    /// JDK 17 实测：`"\\uD801\\uDC28\\u03A3"` → `ς`，前置 `']'` 后 `isBoundary` 的
    /// 副作用使 `"]\\uD801\\uDC28\\u03A3".toLowerCase()` 得 `σ`。
    #[test]
    fn is_boundary_side_effects_match_jdk17() {
        let iso = [0xD801u16, 0xDC28, 0x03A3];
        assert!(final_sigma_in(&iso, 2));
        let lead = [0x005Du16, 0xD801, 0xDC28, 0x03A3];
        assert!(!final_sigma_in(&lead, 3), "JDK isBoundary quirk: sigma is not final after \"]\"");
        assert_eq!(crate::case::lower_units(&lead), vec![0x005Du16, 0xD801, 0xDC28, 0x03C3]);
    }
}
