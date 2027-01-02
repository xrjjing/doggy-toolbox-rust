//! 并排差异的逐词标记：在有限预算内按字符偏移给出两侧需要着色的区间。
//!
//! 词界按连续字母/数字/下划线（含 CJK）、连续空白、单个其它字符切分。
//! 单侧超过 [`MAX_CHARS`] 个字符时退化为整行标差异；去掉公共前后缀后
//! LCS 表超过 [`MAX_CELLS`] 格时只标公共前后缀之间的中段。
//! 两种退化都不做二次方分配，也不做超过预算的循环。

use std::ops::Range;

/// 单侧超过这个字符数不再逐词比对，直接整行标差异。
const MAX_CHARS: usize = 512;
/// 中段 LCS 表 `(n + 1) * (m + 1)` 个 `u16` 格子的上限，超出时只标中段。
const MAX_CELLS: usize = 4096;

/// 比较两行文本，返回两侧各自被改动的区间；区间以 Unicode 字符（不是字节）计，
/// 左闭右开、升序、不重叠，相邻改动已合并成一段。
pub(super) fn word_diff_ranges(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    if old == new {
        return (Vec::new(), Vec::new());
    }
    let (Some(old_chars), Some(new_chars)) = (chars_within(old), chars_within(new)) else {
        return (whole(old), whole(new));
    };
    let old_tokens = tokens(&old_chars);
    let new_tokens = tokens(&new_chars);
    let mut prefix = 0;
    while prefix < old_tokens.len()
        && prefix < new_tokens.len()
        && same(
            &old_chars,
            &old_tokens[prefix],
            &new_chars,
            &new_tokens[prefix],
        )
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_tokens.len() - prefix
        && suffix < new_tokens.len() - prefix
        && same(
            &old_chars,
            &old_tokens[old_tokens.len() - 1 - suffix],
            &new_chars,
            &new_tokens[new_tokens.len() - 1 - suffix],
        )
    {
        suffix += 1;
    }
    let old_mid = &old_tokens[prefix..old_tokens.len() - suffix];
    let new_mid = &new_tokens[prefix..new_tokens.len() - suffix];
    let (mut old_marks, mut new_marks) = (Vec::new(), Vec::new());
    if old_mid.is_empty() && new_mid.is_empty() {
        return (old_marks, new_marks);
    }
    // 纯新增/纯删除，或中段超出 LCS 预算：只标公共前后缀以外的整段中段。
    let budget = (old_mid.len() + 1) * (new_mid.len() + 1);
    if old_mid.is_empty() || new_mid.is_empty() || budget > MAX_CELLS {
        if let Some(span) = span(old_mid) {
            old_marks.push(span);
        }
        if let Some(span) = span(new_mid) {
            new_marks.push(span);
        }
        return (old_marks, new_marks);
    }
    let cols = new_mid.len() + 1;
    // 格子上限 4096 时短边 token 数不超过 63，LCS 长度放得进 u16。
    let mut lcs = vec![0u16; (old_mid.len() + 1) * cols];
    for i in (0..old_mid.len()).rev() {
        for j in (0..new_mid.len()).rev() {
            lcs[i * cols + j] = if same(&old_chars, &old_mid[i], &new_chars, &new_mid[j]) {
                lcs[(i + 1) * cols + j + 1] + 1
            } else {
                lcs[(i + 1) * cols + j].max(lcs[i * cols + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < old_mid.len() && j < new_mid.len() {
        if same(&old_chars, &old_mid[i], &new_chars, &new_mid[j]) {
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * cols + j] >= lcs[i * cols + j + 1] {
            push_token(&mut old_marks, &old_mid[i]);
            i += 1;
        } else {
            push_token(&mut new_marks, &new_mid[j]);
            j += 1;
        }
    }
    for token in &old_mid[i..] {
        push_token(&mut old_marks, token);
    }
    for token in &new_mid[j..] {
        push_token(&mut new_marks, token);
    }
    (old_marks, new_marks)
}

/// 最多收集 `MAX_CHARS` 个字符；超出返回 `None`，避免为超长行分配整行字符表。
fn chars_within(line: &str) -> Option<Vec<char>> {
    if line.len() <= MAX_CHARS {
        // UTF-8 的字符数不会超过字节数。
        return Some(line.chars().collect());
    }
    let mut chars = Vec::with_capacity(MAX_CHARS);
    for c in line.chars() {
        if chars.len() == MAX_CHARS {
            return None;
        }
        chars.push(c);
    }
    Some(chars)
}

fn whole(line: &str) -> Vec<Range<usize>> {
    let count = line.chars().count();
    if count == 0 {
        Vec::new()
    } else {
        vec![0..count]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    Space,
    Symbol,
}

fn class(c: char) -> Class {
    if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else if c.is_whitespace() {
        Class::Space
    } else {
        Class::Symbol
    }
}

/// 切分 token：同类字母/数字/下划线连成一个词，同类空白连成一段，其它字符单独成 token。
fn tokens(chars: &[char]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let kind = class(chars[start]);
        let mut end = start + 1;
        if kind != Class::Symbol {
            while end < chars.len() && class(chars[end]) == kind {
                end += 1;
            }
        }
        out.push(start..end);
        start = end;
    }
    out
}

fn same(old: &[char], old_token: &Range<usize>, new: &[char], new_token: &Range<usize>) -> bool {
    old[old_token.start..old_token.end] == new[new_token.start..new_token.end]
}

fn span(tokens: &[Range<usize>]) -> Option<Range<usize>> {
    Some(tokens.first()?.start..tokens.last()?.end)
}

fn push_token(ranges: &mut Vec<Range<usize>>, token: &Range<usize>) {
    if let Some(last) = ranges.last_mut() {
        if last.end == token.start {
            last.end = token.end;
            return;
        }
    }
    ranges.push(token.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(line: &str, ranges: &[Range<usize>]) -> Vec<String> {
        let chars: Vec<char> = line.chars().collect();
        ranges
            .iter()
            .map(|range| chars[range.start..range.end].iter().collect::<String>())
            .collect()
    }

    #[test]
    fn identical_and_empty_lines_have_no_marks() {
        assert_eq!(word_diff_ranges("", ""), (Vec::new(), Vec::new()));
        assert_eq!(
            word_diff_ranges("same line", "same line"),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn empty_side_marks_other_line_whole() {
        let (old_marks, new_marks) = word_diff_ranges("", "新增");
        assert!(old_marks.is_empty());
        assert_eq!(new_marks, vec![0..2]);
        assert_eq!(pick("新增", &new_marks), ["新增"]);

        let (old_marks, new_marks) = word_diff_ranges("旧行", "");
        assert_eq!(old_marks, vec![0..2]);
        assert!(new_marks.is_empty());
    }

    #[test]
    fn single_word_replacement_marks_exact_char_range() {
        let (old_marks, new_marks) = word_diff_ranges("let x = 1;", "let y = 1;");
        assert_eq!(old_marks, vec![4..5]);
        assert_eq!(new_marks, vec![4..5]);
        assert_eq!(pick("let x = 1;", &old_marks), ["x"]);
        assert_eq!(pick("let y = 1;", &new_marks), ["y"]);
    }

    #[test]
    fn multiple_replacements_keep_separate_ranges() {
        let old = "alpha = one + two";
        let new = "beta = one + three";
        let (old_marks, new_marks) = word_diff_ranges(old, new);
        assert_eq!(old_marks, vec![0..5, 14..17]);
        assert_eq!(new_marks, vec![0..4, 13..18]);
        assert_eq!(pick(old, &old_marks), ["alpha", "two"]);
        assert_eq!(pick(new, &new_marks), ["beta", "three"]);
    }

    #[test]
    fn insertion_and_deletion_mark_only_the_changed_tokens() {
        let (old_marks, new_marks) = word_diff_ranges("f(a)", "f(a, b)");
        assert!(old_marks.is_empty());
        assert_eq!(new_marks, vec![3..6]);
        assert_eq!(pick("f(a, b)", &new_marks), [", b"]);

        let (old_marks, new_marks) = word_diff_ranges("f(a, b)", "f(a)");
        assert_eq!(old_marks, vec![3..6]);
        assert!(new_marks.is_empty());
        assert_eq!(pick("f(a, b)", &old_marks), [", b"]);
    }

    #[test]
    fn whitespace_differences_are_marked() {
        let (old_marks, new_marks) = word_diff_ranges("a  b", "a b");
        assert_eq!(old_marks, vec![1..3]);
        assert_eq!(new_marks, vec![1..2]);
        assert_eq!(pick("a  b", &old_marks), ["  "]);
        assert_eq!(pick("a b", &new_marks), [" "]);

        let (old_marks, new_marks) = word_diff_ranges("x = 1", "x = 1 ");
        assert!(old_marks.is_empty());
        assert_eq!(new_marks, vec![5..6]);
        assert_eq!(pick("x = 1 ", &new_marks), [" "]);
    }

    #[test]
    fn multibyte_and_cjk_offsets_are_in_chars() {
        // 😀 占 4 字节，但偏移按字符计，改动仍是 2..3。
        let (old_marks, new_marks) = word_diff_ranges("a😀b", "a😀c");
        assert_eq!(old_marks, vec![2..3]);
        assert_eq!(new_marks, vec![2..3]);
        assert_eq!(pick("a😀b", &old_marks), ["b"]);
        assert_eq!(pick("a😀c", &new_marks), ["c"]);

        // 连续 CJK 字母算一个词，改其中一个字标出整词。
        let (old_marks, new_marks) = word_diff_ranges("中文名字 = 1", "中文名称 = 1");
        assert_eq!(old_marks, vec![0..4]);
        assert_eq!(new_marks, vec![0..4]);
        assert_eq!(pick("中文名字 = 1", &old_marks), ["中文名字"]);
        assert_eq!(pick("中文名称 = 1", &new_marks), ["中文名称"]);
    }

    #[test]
    fn word_tokens_group_letters_digits_and_underscore_with_single_punctuation() {
        let (old_marks, new_marks) = word_diff_ranges("foo_bar1 = x", "foo_baz1 = x");
        assert_eq!(old_marks, vec![0..8]);
        assert_eq!(new_marks, vec![0..8]);
        assert_eq!(pick("foo_bar1 = x", &old_marks), ["foo_bar1"]);

        let (old_marks, new_marks) = word_diff_ranges("a+b", "a-b");
        assert_eq!(old_marks, vec![1..2]);
        assert_eq!(new_marks, vec![1..2]);
        assert_eq!(pick("a+b", &old_marks), ["+"]);
        assert_eq!(pick("a-b", &new_marks), ["-"]);
    }

    #[test]
    fn overlong_lines_degrade_to_whole_line() {
        let old = format!("{}x", "a".repeat(MAX_CHARS));
        let new = format!("{}y", "a".repeat(MAX_CHARS));
        let (old_marks, new_marks) = word_diff_ranges(&old, &new);
        assert_eq!(old_marks, vec![0..MAX_CHARS + 1]);
        assert_eq!(new_marks, vec![0..MAX_CHARS + 1]);
        assert_eq!(pick(&old, &old_marks), [old.as_str()]);
        assert_eq!(pick(&new, &new_marks), [new.as_str()]);

        // 一侧空、另一侧超长同样只标整行。
        let (old_marks, new_marks) = word_diff_ranges("", &new);
        assert!(old_marks.is_empty());
        assert_eq!(new_marks, vec![0..MAX_CHARS + 1]);

        // 恰好在上限内仍走逐词比对：整串是一个词，改末尾字符标出整个词。
        let old = format!("{}x", "a".repeat(MAX_CHARS - 1));
        let new = format!("{}y", "a".repeat(MAX_CHARS - 1));
        let (old_marks, new_marks) = word_diff_ranges(&old, &new);
        assert_eq!(old_marks, vec![0..MAX_CHARS]);
        assert_eq!(new_marks, vec![0..MAX_CHARS]);
    }

    #[test]
    fn lcs_budget_marks_only_the_differing_middle() {
        let old = format!("head {}tail", "a ".repeat(60));
        let new = format!("head {}tail", "b ".repeat(60));
        // 中段 119×119 个 token 超出 4096 格，退化为公共前缀「head 」与后缀「 tail」之间的中段。
        let (old_marks, new_marks) = word_diff_ranges(&old, &new);
        assert_eq!(old_marks, vec![5..124]);
        assert_eq!(new_marks, vec![5..124]);
        assert_eq!(
            pick(&old, &old_marks),
            [format!("{}a", "a ".repeat(59)).as_str()]
        );
        assert_eq!(
            pick(&new, &new_marks),
            [format!("{}b", "b ".repeat(59)).as_str()]
        );
    }
}
