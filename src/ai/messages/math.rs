//! 最小块级数学公式解析与画布绘制：分式、根号、求和与上下标。
//! 只服务围栏外正文，超限或无法严格解析时由调用方回退成普通文本。
use cpui::{Color, Font, Painter, Sizing, Ui};

const MAX_SOURCE: usize = 2048;
const MAX_DEPTH: usize = 16;

/// 公式语法树，随 `Block` 一起留在正文排版缓存里，渲染时不再重新解析。
#[derive(Debug, PartialEq)]
pub(super) enum MathExpr {
    Text(String),
    Row(Vec<MathExpr>),
    Frac(Box<MathExpr>, Box<MathExpr>),
    Sqrt(Box<MathExpr>),
    Sum {
        lower: Option<Box<MathExpr>>,
        upper: Option<Box<MathExpr>>,
    },
    Script {
        base: Box<MathExpr>,
        sup: Option<Box<MathExpr>>,
        sub: Option<Box<MathExpr>>,
    },
}

impl MathExpr {
    /// 粗估语法树占用，计入正文排版缓存的总字节淘汰。
    pub(super) fn bytes(&self) -> usize {
        let inline = std::mem::size_of::<Self>();
        inline
            + match self {
                Self::Text(text) => text.capacity(),
                Self::Row(items) => {
                    items.capacity() * inline + items.iter().map(Self::bytes).sum::<usize>()
                }
                Self::Frac(num, den) => num.bytes() + den.bytes(),
                Self::Sqrt(inner) => inner.bytes(),
                Self::Sum { lower, upper } => {
                    lower.as_deref().map_or(0, Self::bytes)
                        + upper.as_deref().map_or(0, Self::bytes)
                }
                Self::Script { base, sup, sub } => {
                    base.bytes()
                        + sup.as_deref().map_or(0, Self::bytes)
                        + sub.as_deref().map_or(0, Self::bytes)
                }
            }
    }
}

struct Parser<'a> {
    src: &'a str,
    at: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.src[self.at..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|c| c.is_whitespace()) {
            self.bump();
        }
    }

    /// 顶层或花括号组内的序列；未闭合、空组与非法字符组合都返回 `None`。
    fn sequence(&mut self, depth: usize, in_group: bool) -> Option<MathExpr> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            let Some(c) = self.peek() else {
                return if in_group { None } else { finish(items) };
            };
            if c == '}' {
                return if in_group { finish(items) } else { None };
            }
            let atom = self.atom(depth)?;
            // `\sum` 的 `_`/`^` 已作为上下限消费，其余原子接普通上下标。
            let item = match atom {
                MathExpr::Sum { .. } => atom,
                other => self.scripts(other, depth)?,
            };
            items.push(item);
        }
    }

    fn atom(&mut self, depth: usize) -> Option<MathExpr> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            '\\' => self.command(depth),
            '{' => self.group(depth + 1),
            '^' | '_' | '}' | '$' => None,
            _ => {
                let first = self.bump()?;
                if matches!(
                    first,
                    '+' | '-' | '=' | '*' | '/' | '<' | '>' | '≤' | '≥' | '×' | '÷'
                ) {
                    return Some(MathExpr::Text(first.to_string()));
                }
                let start = self.at - first.len_utf8();
                while let Some(c) = self.peek() {
                    if c.is_whitespace()
                        || matches!(
                            c,
                            '\\' | '^'
                                | '_'
                                | '{'
                                | '}'
                                | '$'
                                | '+'
                                | '-'
                                | '='
                                | '*'
                                | '/'
                                | '<'
                                | '>'
                                | '≤'
                                | '≥'
                                | '×'
                                | '÷'
                        )
                    {
                        break;
                    }
                    self.bump();
                }
                Some(MathExpr::Text(self.src[start..self.at].to_owned()))
            }
        }
    }

    fn command(&mut self, depth: usize) -> Option<MathExpr> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_ws();
        if self.bump()? != '\\' {
            return None;
        }
        let src = self.src;
        let start = self.at;
        while self.peek().is_some_and(|c| c.is_ascii_alphabetic()) {
            self.bump();
        }
        let name = &src[start..self.at];
        match name {
            "frac" => {
                let num = self.group_arg(depth + 1)?;
                let den = self.group_arg(depth + 1)?;
                Some(MathExpr::Frac(Box::new(num), Box::new(den)))
            }
            "sqrt" => {
                let inner = self.group_arg(depth + 1)?;
                Some(MathExpr::Sqrt(Box::new(inner)))
            }
            "sum" => {
                let (mut lower, mut upper) = (None, None);
                loop {
                    self.skip_ws();
                    match self.peek() {
                        Some('_') => {
                            self.bump();
                            if lower.is_some() {
                                return None;
                            }
                            lower = Some(Box::new(self.script_arg(depth + 1)?));
                        }
                        Some('^') => {
                            self.bump();
                            if upper.is_some() {
                                return None;
                            }
                            upper = Some(Box::new(self.script_arg(depth + 1)?));
                        }
                        _ => break,
                    }
                }
                Some(MathExpr::Sum { lower, upper })
            }
            _ => None,
        }
    }

    fn group_arg(&mut self, depth: usize) -> Option<MathExpr> {
        self.skip_ws();
        if self.peek() != Some('{') {
            return None;
        }
        self.group(depth)
    }

    fn group(&mut self, depth: usize) -> Option<MathExpr> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_ws();
        if self.bump() != Some('{') {
            return None;
        }
        let expr = self.sequence(depth, true)?;
        self.skip_ws();
        if self.bump() != Some('}') {
            return None;
        }
        Some(expr)
    }

    fn scripts(&mut self, base: MathExpr, depth: usize) -> Option<MathExpr> {
        let (mut sup, mut sub) = (None, None);
        let mut attached = false;
        loop {
            self.skip_ws();
            match self.peek() {
                Some('^') => {
                    self.bump();
                    if sup.is_some() {
                        return None;
                    }
                    sup = Some(Box::new(self.script_arg(depth + 1)?));
                    attached = true;
                }
                Some('_') => {
                    self.bump();
                    if sub.is_some() {
                        return None;
                    }
                    sub = Some(Box::new(self.script_arg(depth + 1)?));
                    attached = true;
                }
                _ => break,
            }
        }
        if attached {
            Some(MathExpr::Script {
                base: Box::new(base),
                sup,
                sub,
            })
        } else {
            Some(base)
        }
    }

    /// 上下标参数：花括号组或单个原子（单字符、命令）。
    fn script_arg(&mut self, depth: usize) -> Option<MathExpr> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_ws();
        match self.peek()? {
            '{' => self.group(depth),
            '\\' => self.command(depth),
            '^' | '_' | '}' | '$' => None,
            _ => Some(MathExpr::Text(self.bump()?.to_string())),
        }
    }
}

fn finish(mut items: Vec<MathExpr>) -> Option<MathExpr> {
    match items.len() {
        0 => None,
        1 => items.pop(),
        _ => Some(MathExpr::Row(items)),
    }
}

/// 解析单个公式源码；空串、超过 2048 字节、超过 16 层递归或未知命令都返回 `None`。
pub(super) fn parse_formula(source: &str) -> Option<MathExpr> {
    if source.is_empty() || source.len() > MAX_SOURCE {
        return None;
    }
    let mut parser = Parser { src: source, at: 0 };
    let expr = parser.sequence(0, false)?;
    parser.skip_ws();
    (parser.at == source.len()).then_some(expr)
}

fn script_size(size: f32) -> f32 {
    (size * 0.72).max(8.0)
}

fn line_height(size: f32) -> f32 {
    size * 1.25
}

fn ascent(size: f32) -> f32 {
    size * 0.95
}

fn row_gap(size: f32) -> f32 {
    size * 0.06
}

fn frac_gap(size: f32) -> f32 {
    size * 0.22
}

fn frac_bar(size: f32) -> f32 {
    (size * 0.06).max(1.0)
}

fn frac_pad(size: f32) -> f32 {
    size * 0.18
}

fn sqrt_font(size: f32) -> Font {
    Font::ui(size * 1.1)
}

fn sqrt_top(size: f32) -> f32 {
    size * 0.16
}

fn sum_font(size: f32) -> Font {
    Font::ui(size * 1.15)
}

fn sum_gap(size: f32) -> f32 {
    size * 0.08
}

fn sum_glyph_metrics(size: f32) -> (f32, f32) {
    let s = size * 1.15;
    (line_height(s), ascent(s))
}

/// 返回（总高，基线距顶部）；只依赖字号与结构，画布高度据此在第一帧前就能算出。
fn metrics(expr: &MathExpr, size: f32) -> (f32, f32) {
    match expr {
        MathExpr::Text(_) => (line_height(size), ascent(size)),
        MathExpr::Row(items) => {
            if items.is_empty() {
                return (line_height(size), ascent(size));
            }
            let mut above = 0.0_f32;
            let mut below = 0.0_f32;
            for item in items {
                let (h, baseline) = metrics(item, size);
                above = above.max(baseline);
                below = below.max(h - baseline);
            }
            (above + below, above)
        }
        MathExpr::Frac(num, den) => {
            let (num_h, _) = metrics(num, size);
            let (den_h, _) = metrics(den, size);
            let gap = frac_gap(size);
            let bar = frac_bar(size);
            let total = num_h + gap + bar + gap + den_h;
            (total, num_h + gap + bar / 2.0)
        }
        MathExpr::Sqrt(inner) => {
            let (inner_h, inner_baseline) = metrics(inner, size);
            let top = sqrt_top(size);
            (inner_h + top, inner_baseline + top)
        }
        MathExpr::Sum { lower, upper } => {
            let (glyph_h, glyph_baseline) = sum_glyph_metrics(size);
            let s = script_size(size);
            let gap = sum_gap(size);
            let mut top = 0.0_f32;
            let mut total = glyph_h;
            if let Some(upper) = upper {
                let (upper_h, _) = metrics(upper, s);
                top += upper_h + gap;
                total += upper_h + gap;
            }
            if let Some(lower) = lower {
                let (lower_h, _) = metrics(lower, s);
                total += gap + lower_h;
            }
            (total, top + glyph_baseline)
        }
        MathExpr::Script { base, sup, sub } => {
            let (base_h, base_baseline) = metrics(base, size);
            let s = script_size(size);
            let mut min_top = 0.0_f32;
            let mut max_bottom = base_h;
            if let Some(sup) = sup {
                let (h, baseline) = metrics(sup, s);
                let top = base_baseline - size * 0.34 - baseline;
                min_top = min_top.min(top);
                max_bottom = max_bottom.max(top + h);
            }
            if let Some(sub) = sub {
                let (h, baseline) = metrics(sub, s);
                let top = base_baseline + size * 0.22 - baseline;
                min_top = min_top.min(top);
                max_bottom = max_bottom.max(top + h);
            }
            (max_bottom - min_top, base_baseline - min_top)
        }
    }
}

fn width(p: &Painter<'_>, expr: &MathExpr, size: f32) -> f32 {
    match expr {
        MathExpr::Text(text) => p.measure(Font::ui(size), text),
        MathExpr::Row(items) => {
            let sum: f32 = items.iter().map(|item| width(p, item, size)).sum();
            let gaps = items.len().saturating_sub(1) as f32 * row_gap(size);
            sum + gaps
        }
        MathExpr::Frac(num, den) => {
            width(p, num, size).max(width(p, den, size)) + 2.0 * frac_pad(size)
        }
        MathExpr::Sqrt(inner) => {
            p.measure(sqrt_font(size), "√") + width(p, inner, size) + size * 0.12
        }
        MathExpr::Sum { lower, upper } => {
            let s = script_size(size);
            let mut widest = p.measure(sum_font(size), "∑");
            if let Some(upper) = upper {
                widest = widest.max(width(p, upper, s));
            }
            if let Some(lower) = lower {
                widest = widest.max(width(p, lower, s));
            }
            widest
        }
        MathExpr::Script { base, sup, sub } => {
            let s = script_size(size);
            let mut widest = 0.0_f32;
            if let Some(sup) = sup {
                widest = widest.max(width(p, sup, s));
            }
            if let Some(sub) = sub {
                widest = widest.max(width(p, sub, s));
            }
            width(p, base, size) + widest
        }
    }
}

fn draw(p: &mut Painter<'_>, expr: &MathExpr, size: f32, x: f32, y: f32, color: Color) {
    match expr {
        MathExpr::Text(text) => p.text(Font::ui(size), (x, y), text, color),
        MathExpr::Row(items) => {
            let above = items
                .iter()
                .map(|item| metrics(item, size).1)
                .fold(0.0_f32, f32::max);
            let mut cursor = x;
            for item in items {
                let (_, baseline) = metrics(item, size);
                draw(p, item, size, cursor, y + above - baseline, color);
                cursor += width(p, item, size) + row_gap(size);
            }
        }
        MathExpr::Frac(num, den) => {
            let (num_h, _) = metrics(num, size);
            let gap = frac_gap(size);
            let bar = frac_bar(size);
            let pad = frac_pad(size);
            let nw = width(p, num, size);
            let dw = width(p, den, size);
            let w = nw.max(dw) + 2.0 * pad;
            draw(p, num, size, x + (w - nw) / 2.0, y, color);
            let bar_y = y + num_h + gap + bar / 2.0;
            p.line(
                (x + pad * 0.25, bar_y),
                (x + w - pad * 0.25, bar_y),
                bar,
                color,
            );
            draw(
                p,
                den,
                size,
                x + (w - dw) / 2.0,
                y + num_h + gap + bar + gap,
                color,
            );
        }
        MathExpr::Sqrt(inner) => {
            let top = sqrt_top(size);
            let glyph_font = sqrt_font(size);
            let glyph_w = p.measure(glyph_font, "√");
            let w = width(p, expr, size);
            let bar = (size * 0.06).max(1.0);
            p.text(glyph_font, (x, y), "√", color);
            draw(p, inner, size, x + glyph_w, y + top, color);
            p.line((x + glyph_w * 0.9, y + top), (x + w, y + top), bar, color);
        }
        MathExpr::Sum { lower, upper } => {
            let s = script_size(size);
            let gap = sum_gap(size);
            let (glyph_h, _) = sum_glyph_metrics(size);
            let glyph_font = sum_font(size);
            let glyph_w = p.measure(glyph_font, "∑");
            let w = width(p, expr, size);
            let mut cursor = y;
            if let Some(upper) = upper {
                let (upper_h, _) = metrics(upper, s);
                let upper_w = width(p, upper, s);
                draw(p, upper, s, x + (w - upper_w) / 2.0, cursor, color);
                cursor += upper_h + gap;
            }
            p.text(glyph_font, (x + (w - glyph_w) / 2.0, cursor), "∑", color);
            cursor += glyph_h + gap;
            if let Some(lower) = lower {
                let lower_w = width(p, lower, s);
                draw(p, lower, s, x + (w - lower_w) / 2.0, cursor, color);
            }
        }
        MathExpr::Script { base, sup, sub } => {
            let (_, base_baseline) = metrics(base, size);
            let s = script_size(size);
            let mut min_top = 0.0_f32;
            let mut sup_top = None;
            let mut sub_top = None;
            if let Some(sup) = sup {
                let (_, baseline) = metrics(sup, s);
                let top = base_baseline - size * 0.34 - baseline;
                min_top = min_top.min(top);
                sup_top = Some(top);
            }
            if let Some(sub) = sub {
                let (_, baseline) = metrics(sub, s);
                let top = base_baseline + size * 0.22 - baseline;
                min_top = min_top.min(top);
                sub_top = Some(top);
            }
            let top_y = y - min_top;
            draw(p, base, size, x, top_y, color);
            let base_w = width(p, base, size);
            if let (Some(sup), Some(top)) = (sup, sup_top) {
                draw(p, sup, s, x + base_w, top_y + top, color);
            }
            if let (Some(sub), Some(top)) = (sub, sub_top) {
                draw(p, sub, s, x + base_w, top_y + top, color);
            }
        }
    }
}

/// 块级公式：宽度撑满正文列、整体居中，无障碍名保留源公式，颜色沿用主题正文。
pub(super) fn render(ui: &mut Ui<'_>, source: &str, expr: &MathExpr, mt: f32) {
    let t = ui.theme();
    let size = t.font_size;
    let color = t.foreground;
    let (height, _) = metrics(expr, size);
    ui.column().w_fill().mt(mt).gap(0).children(|ui| {
        ui.canvas(Sizing::FILL, height)
            .aria_label(source)
            .paint(|p| {
                let (w, h) = p.size();
                if w <= 0.0 || h <= 0.0 {
                    return;
                }
                let formula_w = width(p, expr, size);
                draw(p, expr, size, (w - formula_w) / 2.0, 0.0, color);
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> MathExpr {
        MathExpr::Text(value.to_owned())
    }

    #[test]
    fn parses_frac_sqrt_sum_and_scripts() {
        assert_eq!(
            parse_formula("\\frac{1}{2}"),
            Some(MathExpr::Frac(Box::new(text("1")), Box::new(text("2"))))
        );
        assert_eq!(
            parse_formula("\\sqrt{x}"),
            Some(MathExpr::Sqrt(Box::new(text("x"))))
        );
        assert_eq!(
            parse_formula("x^2"),
            Some(MathExpr::Script {
                base: Box::new(text("x")),
                sup: Some(Box::new(text("2"))),
                sub: None,
            })
        );
        assert_eq!(
            parse_formula("a_i^{n+1}"),
            Some(MathExpr::Script {
                base: Box::new(text("a")),
                sup: Some(Box::new(MathExpr::Row(vec![
                    text("n"),
                    text("+"),
                    text("1")
                ]))),
                sub: Some(Box::new(text("i"))),
            })
        );
        assert_eq!(
            parse_formula("\\sum_{i=1}^n x"),
            Some(MathExpr::Row(vec![
                MathExpr::Sum {
                    lower: Some(Box::new(MathExpr::Row(vec![
                        text("i"),
                        text("="),
                        text("1"),
                    ]))),
                    upper: Some(Box::new(text("n"))),
                },
                text("x"),
            ]))
        );
        assert_eq!(
            parse_formula("\\sum_{i=1}^n"),
            Some(MathExpr::Sum {
                lower: Some(Box::new(MathExpr::Row(vec![
                    text("i"),
                    text("="),
                    text("1"),
                ]))),
                upper: Some(Box::new(text("n"))),
            })
        );
        assert!(parse_formula("(a+b)[x]").is_some());
        assert_eq!(parse_formula("12"), Some(text("12")));
        assert_eq!(
            parse_formula("x+y_i^2"),
            Some(MathExpr::Row(vec![
                text("x"),
                text("+"),
                MathExpr::Script {
                    base: Box::new(text("y")),
                    sup: Some(Box::new(text("2"))),
                    sub: Some(Box::new(text("i"))),
                },
            ])),
            "上下标必须只作用于运算符前最近的原子"
        );
    }

    #[test]
    fn rejects_unknown_commands_illegal_combinations_and_limits() {
        for bad in [
            "\\unknown{x}",
            "\\frac{1}",
            "\\frac12",
            "\\sqrt x",
            "x^2^3",
            "x_1_2",
            "^2",
            "x^",
            "x_",
            "{a",
            "a}",
            "\\frac{}{2}",
            "a$b",
            "",
            "   ",
        ] {
            assert!(parse_formula(bad).is_none(), "应拒绝非法公式：{bad:?}");
        }
        let exact = "a".repeat(MAX_SOURCE);
        assert!(parse_formula(&exact).is_some(), "2048 字节应允许");
        let over = "a".repeat(MAX_SOURCE + 1);
        assert!(parse_formula(&over).is_none(), "超过 2048 字节应回退");
        let nested = format!("{}x{}", "{".repeat(MAX_DEPTH), "}".repeat(MAX_DEPTH));
        assert!(parse_formula(&nested).is_some(), "16 层嵌套应允许");
        let too_deep = format!(
            "{}x{}",
            "{".repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert!(parse_formula(&too_deep).is_none(), "超过 16 层应回退");
        let deep_sum = format!(
            "{}x{}",
            "\\sqrt{".repeat(MAX_DEPTH + 1),
            "}".repeat(MAX_DEPTH + 1)
        );
        assert!(parse_formula(&deep_sum).is_none(), "递归命令超限应回退");
    }
}
