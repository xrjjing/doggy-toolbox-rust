//! 仅排版围栏外的正文与围栏内代码高亮；原始 Markdown 留给复制、导出和后续对话。
use cpui::{Align, Color, FontWeight, RichTextUi, Scrollbar, Theme, Ui};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};

/// 代码块的字号沿用主题小字档，行高取小字档设计值的 1.6 倍（默认 19）。
/// `Theme` 的 `font_size_sm` 已折入 `text_scale`，而 `.line_height()` 会再乘一次，
/// 所以先除掉缩放，仅由 CPUI 施加一次；正文与标题则不设字号，直接沿用主题默认正文字号。
fn code_line_height(t: &Theme) -> f32 {
    (t.font_size_sm / t.text_scale * 1.6).round()
}

#[derive(Debug, PartialEq)]
enum Line<'a> {
    Heading(&'a str),
    Item(&'a str, &'a str),
    Quote(&'a str),
    Divider,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    Rust,
    Js,
    Python,
    Shell,
    Json,
    Sql,
    Plain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Plain,
    Keyword,
    Type,
    String,
    Comment,
    Number,
    Key,
}

struct Palette {
    keyword: Color,
    ty: Color,
    string: Color,
    comment: Color,
    number: Color,
    key: Color,
    gutter: Color,
}

/// 代码块卡片底色，由外层卡片统一绘制一次；正文两条布局保持透明，避免重复铺底遮边。
pub(super) fn code_background(t: &Theme) -> Color {
    if t.is_dark() {
        t.background.mix(t.surface, 0.55)
    } else {
        t.surface.mix(t.muted, 0.22)
    }
}

impl Palette {
    fn from_theme(t: &Theme) -> Self {
        if t.is_dark() {
            Self {
                keyword: Color::hex(0xc084fc),
                ty: Color::hex(0x60a5fa),
                string: Color::hex(0x4ade80),
                comment: t.muted_foreground.alpha(0.85),
                number: Color::hex(0xfbbf24),
                key: Color::hex(0x38bdf8),
                gutter: t.muted_foreground.alpha(0.46),
            }
        } else {
            Self {
                keyword: Color::hex(0x7c3aed),
                ty: Color::hex(0x2563eb),
                string: Color::hex(0x15803d),
                comment: t.muted_foreground.alpha(0.88),
                number: Color::hex(0xb45309),
                key: Color::hex(0x0369a1),
                gutter: t.muted_foreground.alpha(0.52),
            }
        }
    }

    fn color(&self, kind: TokenKind) -> Option<Color> {
        match kind {
            TokenKind::Plain => None,
            TokenKind::Keyword => Some(self.keyword),
            TokenKind::Type => Some(self.ty),
            TokenKind::String => Some(self.string),
            TokenKind::Comment => Some(self.comment),
            TokenKind::Number => Some(self.number),
            TokenKind::Key => Some(self.key),
        }
    }
}

/// 归并常见围栏语言别名，展示清晰标签并映射到语法词法规则。
pub(super) fn display_language(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => "Rust",
        "js" | "jsx" | "javascript" | "mjs" | "cjs" => "JavaScript",
        "ts" | "tsx" | "typescript" => "TypeScript",
        "py" | "python" => "Python",
        "sh" | "bash" | "zsh" | "shell" => "Shell",
        "json" | "jsonc" => "JSON",
        "sql" => "SQL",
        "toml" => "TOML",
        "yaml" | "yml" => "YAML",
        "html" | "xml" => "HTML",
        "css" | "scss" => "CSS",
        "go" | "golang" => "Go",
        "c" | "h" => "C",
        "cpp" | "cc" | "cxx" | "c++" => "C++",
        "java" => "Java",
        "swift" => "Swift",
        "md" | "markdown" => "Markdown",
        "" | "代码" | "text" | "txt" | "plain" => "纯文本",
        _ => "",
    }
}

fn detect_lang(raw: &str) -> Lang {
    match raw.trim().to_ascii_lowercase().as_str() {
        "rs" | "rust" => Lang::Rust,
        "js" | "jsx" | "javascript" | "mjs" | "cjs" | "ts" | "tsx" | "typescript" | "go"
        | "golang" | "c" | "h" | "cpp" | "cc" | "cxx" | "c++" | "java" | "swift" => Lang::Js,
        "py" | "python" => Lang::Python,
        "sh" | "bash" | "zsh" | "shell" | "toml" | "yaml" | "yml" => Lang::Shell,
        "json" | "jsonc" => Lang::Json,
        "sql" => Lang::Sql,
        _ => Lang::Plain,
    }
}

fn is_keyword(lang: Lang, word: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "use"
                | "mod"
                | "const"
                | "static"
                | "type"
                | "where"
                | "async"
                | "await"
                | "move"
                | "ref"
                | "as"
                | "break"
                | "continue"
                | "self"
                | "Self"
                | "super"
                | "crate"
                | "true"
                | "false"
        ),
        Lang::Js => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "class"
                | "extends"
                | "new"
                | "this"
                | "import"
                | "export"
                | "from"
                | "default"
                | "async"
                | "await"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "typeof"
                | "interface"
                | "type"
                | "enum"
                | "func"
                | "package"
                | "defer"
                | "go"
                | "struct"
                | "public"
                | "private"
                | "static"
                | "void"
                | "true"
                | "false"
                | "null"
                | "undefined"
                | "nil"
        ),
        Lang::Python => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "try"
                | "except"
                | "finally"
                | "with"
                | "as"
                | "import"
                | "from"
                | "pass"
                | "break"
                | "continue"
                | "yield"
                | "lambda"
                | "async"
                | "await"
                | "and"
                | "or"
                | "not"
                | "is"
                | "True"
                | "False"
                | "None"
        ),
        Lang::Shell => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "in"
                | "function"
                | "export"
                | "local"
                | "return"
                | "exit"
                | "true"
                | "false"
        ),
        Lang::Json => matches!(word, "true" | "false" | "null"),
        Lang::Sql => {
            let upper = word.to_ascii_uppercase();
            matches!(
                upper.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "TABLE"
                    | "ALTER"
                    | "DROP"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "ON"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "NULL"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "LIMIT"
                    | "PRIMARY"
                    | "KEY"
                    | "TEXT"
                    | "INTEGER"
            )
        }
        Lang::Plain => false,
    }
}

fn is_type_name(lang: Lang, word: &str) -> bool {
    match lang {
        Lang::Rust | Lang::Js | Lang::Python => {
            word.starts_with(|c: char| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase())
        }
        _ => false,
    }
}

/// 逐行轻量词法切分：完整保留原文每一个字节（含缩进与非 ASCII 字符），
/// 仅附带高亮颜色分类，绝不改写代码内容。
fn tokenize_line<'a>(line: &'a str, lang: Lang) -> Vec<(&'a str, TokenKind)> {
    if lang == Lang::Plain || line.is_empty() {
        return vec![(line, TokenKind::Plain)];
    }
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    let mut plain_start = 0;

    let flush_plain = |out: &mut Vec<(&'a str, TokenKind)>, start: usize, end: usize| {
        if start < end {
            out.push((&line[start..end], TokenKind::Plain));
        }
    };

    while i < len {
        let b = bytes[i];
        // 行注释
        if matches!(lang, Lang::Rust | Lang::Js | Lang::Json)
            && b == b'/'
            && i + 1 < len
            && bytes[i + 1] == b'/'
        {
            flush_plain(&mut out, plain_start, i);
            out.push((&line[i..], TokenKind::Comment));
            return out;
        }
        if matches!(lang, Lang::Python | Lang::Shell) && b == b'#' {
            flush_plain(&mut out, plain_start, i);
            out.push((&line[i..], TokenKind::Comment));
            return out;
        }
        if lang == Lang::Sql && b == b'-' && i + 1 < len && bytes[i + 1] == b'-' {
            flush_plain(&mut out, plain_start, i);
            out.push((&line[i..], TokenKind::Comment));
            return out;
        }

        // 字符串字面量（Rust 生命周期 `'a` 不按字符常量吞掉整行）
        let is_quote = b == b'"'
            || (b == b'`' && matches!(lang, Lang::Js | Lang::Shell))
            || (b == b'\''
                && (lang != Lang::Rust
                    || (i + 2 < len && (bytes[i + 2] == b'\'' || (bytes[i + 1] == b'\\' && i + 3 < len && bytes[i + 3] == b'\'')))));
        if is_quote {
            flush_plain(&mut out, plain_start, i);
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let mut kind = TokenKind::String;
            if lang == Lang::Json && quote == b'"' {
                let mut look = i;
                while look < len && matches!(bytes[look], b' ' | b'\t') {
                    look += 1;
                }
                if look < len && bytes[look] == b':' {
                    kind = TokenKind::Key;
                }
            }
            out.push((&line[start..i], kind));
            plain_start = i;
            continue;
        }

        // 数字字面量
        if b.is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
        {
            flush_plain(&mut out, plain_start, i);
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || matches!(bytes[i], b'_' | b'.'))
            {
                i += 1;
            }
            out.push((&line[start..i], TokenKind::Number));
            plain_start = i;
            continue;
        }

        // 标识符 / 关键字 / 类型名
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            i += 1;
            while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let kind = if is_keyword(lang, word) {
                TokenKind::Keyword
            } else if is_type_name(lang, word) {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            if kind != TokenKind::Plain {
                flush_plain(&mut out, plain_start, start);
                out.push((word, kind));
                plain_start = i;
            }
            continue;
        }

        // 跳过完整 UTF-8 字符，避免切在多字节中间。
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    flush_plain(&mut out, plain_start, len);
    if out.is_empty() {
        out.push((line, TokenKind::Plain));
    }
    out
}

const CACHE_LIMIT: usize = 4 * 1024 * 1024;

/// 影响排版的主题条件，任一变化都让缓存失效。
#[derive(Clone, Copy)]
struct Conditions {
    font_size: u32,
    font_size_sm: u32,
    text_scale: u32,
}

impl Conditions {
    fn of(ui: &Ui<'_>) -> Self {
        let t = ui.theme();
        Self {
            font_size: t.font_size.to_bits(),
            font_size_sm: t.font_size_sm.to_bits(),
            text_scale: t.text_scale.to_bits(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey {
    hash: u64,
    len: usize,
    prose: bool,
    lang: u8,
    wrap: bool,
    font_size: u32,
    font_size_sm: u32,
    text_scale: u32,
}

impl CacheKey {
    fn prose(text: &str, c: Conditions) -> Self {
        Self {
            hash: content_hash(text),
            len: text.len(),
            prose: true,
            lang: 0,
            wrap: false,
            font_size: c.font_size,
            font_size_sm: c.font_size_sm,
            text_scale: c.text_scale,
        }
    }

    fn code(text: &str, lang: Lang, wrap: bool, c: Conditions) -> Self {
        Self {
            hash: content_hash(text),
            len: text.len(),
            prose: false,
            lang: lang as u8,
            wrap,
            font_size: c.font_size,
            font_size_sm: c.font_size_sm,
            text_scale: c.text_scale,
        }
    }
}

fn content_hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

enum EntryData {
    Prose(ProseLayout),
    Code(CodeLayout),
}

struct Entry {
    data: EntryData,
    bytes: usize,
}

/// 跨帧存活的正文解析与代码分词缓存：按内容哈希与排版条件索引，总字节超限按最旧淘汰。
#[derive(Default)]
pub(in crate::ai) struct Typeset {
    entries: HashMap<CacheKey, Entry>,
    order: VecDeque<CacheKey>,
    bytes: usize,
}

impl Typeset {
    fn lookup(&self, key: &CacheKey) -> Option<&EntryData> {
        self.entries.get(key).map(|entry| &entry.data)
    }

    fn store(&mut self, key: CacheKey, data: EntryData, bytes: usize) {
        if let Some(entry) = self.entries.get_mut(&key) {
            self.bytes -= entry.bytes;
            entry.bytes = bytes;
            entry.data = data;
            self.bytes += bytes;
            return;
        }
        self.entries.insert(key, Entry { data, bytes });
        self.order.push_back(key);
        self.bytes += bytes;
        while self.bytes > CACHE_LIMIT {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(entry) = self.entries.remove(&old) {
                self.bytes -= entry.bytes;
            }
        }
    }
}

struct CodeLine {
    start: usize,
    end: usize,
    tokens: (u32, u32),
}

#[derive(Clone, Copy)]
struct Token {
    start: u32,
    end: u32,
    kind: TokenKind,
}

struct CodeLayout {
    lines: Vec<CodeLine>,
    tokens: Vec<Token>,
}

impl CodeLayout {
    /// 粗估条目占用：计入源文本长度与各结构体容量，供总字节上限淘汰。
    fn bytes(&self, text_len: usize) -> usize {
        text_len
            + std::mem::size_of::<Self>()
            + self.lines.capacity() * std::mem::size_of::<CodeLine>()
            + self.tokens.capacity() * std::mem::size_of::<Token>()
    }
}

/// 一次解析出所有行的切片范围与分词结果，渲染时直接复用，不再逐帧分词。
fn parse_code(code: &str, lang: Lang) -> CodeLayout {
    // 去掉仅用于闭合围栏前的最后一个换行，避免多出一个空行号；空块保留 1 行。
    let display = code
        .strip_suffix("\r\n")
        .or_else(|| code.strip_suffix('\n'))
        .unwrap_or(code);
    let mut layout = CodeLayout { lines: Vec::new(), tokens: Vec::new() };
    if display.is_empty() {
        layout.lines.push(CodeLine { start: 0, end: 0, tokens: (0, 0) });
        return layout;
    }
    let mut offset = 0;
    for raw in display.split('\n') {
        let raw_start = offset;
        offset += raw.len() + 1;
        let line_len = raw.strip_suffix('\r').map_or(raw.len(), str::len);
        let (start, end) = (raw_start, raw_start + line_len);
        let line = &code[start..end];
        let token_start = layout.tokens.len() as u32;
        if !line.is_empty() {
            let base = line.as_ptr() as usize;
            for (slice, kind) in tokenize_line(line, lang) {
                let at = slice.as_ptr() as usize - base;
                layout.tokens.push(Token {
                    start: at as u32,
                    end: (at + slice.len()) as u32,
                    kind,
                });
            }
        }
        let token_end = layout.tokens.len() as u32;
        layout.lines.push(CodeLine { start, end, tokens: (token_start, token_end) });
    }
    if layout.lines.is_empty() {
        layout.lines.push(CodeLine { start: 0, end: 0, tokens: (0, 0) });
    }
    layout
}

/// 横向滚动时固定行号列，软换行时按每个逻辑行的实际高度排版。
#[cfg(test)]
pub(super) fn code_block_mode(ui: &mut Ui<'_>, raw_language: &str, code: &str, wrap: bool) {
    let mut cache = Typeset::default();
    code_block_mode_cached(ui, &mut cache, raw_language, code, wrap);
}

pub(in crate::ai) fn code_block_mode_cached(
    ui: &mut Ui<'_>,
    cache: &mut Typeset,
    raw_language: &str,
    code: &str,
    wrap: bool,
) {
    let lang = detect_lang(raw_language);
    let key = CacheKey::code(code, lang, wrap, Conditions::of(ui));
    if !cache.entries.contains_key(&key) {
        let layout = parse_code(code, lang);
        let bytes = layout.bytes(code.len());
        if bytes > CACHE_LIMIT {
            render_code_block(ui, code, &layout, wrap);
            return;
        }
        cache.store(key, EntryData::Code(layout), bytes);
    }
    let Some(EntryData::Code(layout)) = cache.lookup(&key) else { return };
    render_code_block(ui, code, layout, wrap);
}

fn render_code_block(ui: &mut Ui<'_>, code: &str, layout: &CodeLayout, wrap: bool) {
    let t = ui.theme();
    let palette = Palette::from_theme(&t);
    let line_count = layout.lines.len();
    let digits = line_count.to_string().len().max(2);
    // 行号列是布局宽度，按主题小字档（已含 text_scale）的实际字宽推算。
    let gutter_w = (digits as f32) * (t.font_size_sm * 0.64) + 16.0;
    let line_h = code_line_height(&t);
    let line_text = |line: &CodeLine| &code[line.start..line.end];
    let line_tokens = |line: &CodeLine| &layout.tokens[line.tokens.0 as usize..line.tokens.1 as usize];

    if wrap {
        // 行号跟随逻辑行，长标识符按代码区宽度换行，不把后续行号挤到上一行。
        ui.column().w_fill().py(10).gap(0).children(|ui| {
            for (i, line) in layout.lines.iter().enumerate() {
                ui.row().w_fill().overflow_hidden().pl(gutter_w + 12.).pr(12).children(|ui| {
                    ui.column().absolute().left(8).top(0).w(gutter_w - 16.).children(|ui| {
                        ui.text(i + 1).mono().text_sm().line_height(line_h)
                            .tabular_nums(true).text_align(Align::End).text_color(palette.gutter).w_fill();
                    });
                    code_line(ui, line_text(line), line_tokens(line), &palette, line_h, true);
                });
            }
        });
        return;
    }
    ui.row()
        .w_fill()
        .gap(0)
        .items_stretch()
        .children(|ui| {
            // 左侧行号列（独立不参与代码文本选中），只靠弱化字色定位，不加色块干扰正文。
            ui.column()
                .w(gutter_w)
                .px(8)
                .py(10)
                .gap(0)
                .children(|ui| {
                    for n in 1..=line_count {
                        ui.text(n)
                            .mono()
                            .text_sm()
                            .line_height(line_h)
                            .tabular_nums(true)
                            .text_align(Align::End)
                            .text_color(palette.gutter)
                            .w_fill();
                    }
                });

            ui.scroll()
                .flex_row()
                .w_fill()
                .scrollbar(Scrollbar::Hover)
                .children(|ui| {
                    ui.column().px(12).py(10).gap(0).children(|ui| {
                        for line in &layout.lines {
                            code_line(ui, line_text(line), line_tokens(line), &palette, line_h, false);
                        }
                    });
                });
        });
}

fn code_line(
    ui: &mut Ui<'_>,
    line: &str,
    tokens: &[Token],
    palette: &Palette,
    line_h: f32,
    wrap: bool,
) {
    if line.is_empty() {
        ui.text(" ").mono().text_sm().line_height(line_h);
        return;
    }
    let rt = ui.rich_text::<()>(|rt| {
        for token in tokens {
            let slice = &line[token.start as usize..token.end as usize];
            let run = rt.text(slice).mono();
            if let Some(color) = palette.color(token.kind) {
                let run = run.text_color(color);
                if token.kind == TokenKind::Comment {
                    run.italic();
                }
            }
        }
    })
    .text_sm()
    .line_height(line_h)
    .selectable();
    if wrap {
        // Grow 会保留最长单词的最小宽度，按容器比例才能让长标识符换行。
        rt.w(cpui::Sizing::Percent(1.0));
    } else {
        rt.truncate();
    }
}

fn classify(line: &str) -> Line<'_> {
    let left = line.trim_start_matches(' ');
    if line.len() - left.len() > 3 {
        return Line::Plain;
    }
    let title = left.trim_start_matches('#');
    let level = left.len() - title.len();
    if (1..=6).contains(&level) && title.starts_with(char::is_whitespace) {
        return Line::Heading(title.trim_start());
    }
    if let Some(quote) = left.strip_prefix('>') {
        return Line::Quote(quote.trim_start());
    }
    if is_divider(left) {
        return Line::Divider;
    }
    if let Some((marker, body)) = left.split_once(char::is_whitespace) {
        if matches!(marker, "-" | "+" | "*") {
            let body = body.trim_start();
            if let Some((checked, rest)) = task_marker(body) {
                // 用文本符号显示勾选态，不引入额外控件。
                return Line::Item(if checked { "☑" } else { "☐" }, rest);
            }
            return Line::Item("•", body);
        }
        if let Some(n) = marker.strip_suffix(['.', ')'])
            && (1..=9).contains(&n.len())
            && n.bytes().all(|b| b.is_ascii_digit())
        {
            return Line::Item(marker, body.trim_start());
        }
    }
    Line::Plain
}

fn is_divider(text: &str) -> bool {
    let mut marks = text.chars().filter(|c| !matches!(c, ' ' | '\t'));
    let Some(first) = marks.next() else { return false };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let mut count = 1usize;
    for c in marks {
        if c != first {
            return false;
        }
        count += 1;
    }
    count >= 3
}

fn task_marker(body: &str) -> Option<(bool, &str)> {
    let rest = body.strip_prefix('[')?;
    let (mark, after) = rest.split_once(']')?;
    let checked = match mark {
        " " => false,
        "x" | "X" => true,
        _ => return None,
    };
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    Some((checked, after.trim_start()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InlineKind {
    Plain,
    Strong,
    Italic,
    Code,
    LinkLabel,
    LinkUrl,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    start: u32,
    end: u32,
    kind: InlineKind,
}

#[derive(Debug, Clone, Copy)]
enum MarkerKind {
    Symbol(&'static str),
    Source { start: usize, end: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellAlign {
    Start,
    Center,
    End,
}

struct Cell {
    start: usize,
    end: usize,
    spans: Vec<Span>,
    markup: bool,
}

struct Table {
    cols: usize,
    aligns: Vec<CellAlign>,
    rows: Vec<Vec<Cell>>,
}

enum Block {
    Paragraph { start: usize, end: usize, spans: Vec<Span>, markup: bool },
    Heading { start: usize, end: usize, spans: Vec<Span> },
    Item { marker: MarkerKind, start: usize, end: usize, spans: Vec<Span>, markup: bool },
    Quote { start: usize, end: usize, spans: Vec<Span>, markup: bool },
    Divider,
    Table(Table),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Paragraph,
    Heading,
    Item,
    Quote,
    Divider,
    Table,
}

impl Block {
    fn kind(&self) -> BlockKind {
        match self {
            Block::Paragraph { .. } => BlockKind::Paragraph,
            Block::Heading { .. } => BlockKind::Heading,
            Block::Item { .. } => BlockKind::Item,
            Block::Quote { .. } => BlockKind::Quote,
            Block::Divider => BlockKind::Divider,
            Block::Table(_) => BlockKind::Table,
        }
    }
}

/// 相邻块间距按 winc 的 base 倍数计算，字号与缩放经主题条件进入缓存键。
fn block_gap(prev: BlockKind, next: BlockKind, base: f32) -> f32 {
    match next {
        BlockKind::Heading | BlockKind::Divider => base * 1.5,
        _ => match (prev, next) {
            (BlockKind::Divider, _) => base * 1.5,
            (BlockKind::Item, BlockKind::Item) => base * 0.25,
            _ => base,
        },
    }
}

struct ProseLayout {
    blocks: Vec<Block>,
}

impl ProseLayout {
    /// 粗估条目占用：计入源文本长度与各结构体容量，供总字节上限淘汰。
    fn bytes(&self, text_len: usize) -> usize {
        let mut bytes = text_len
            + std::mem::size_of::<Self>()
            + self.blocks.capacity() * std::mem::size_of::<Block>();
        for block in &self.blocks {
            match block {
                Block::Paragraph { spans, .. }
                | Block::Heading { spans, .. }
                | Block::Item { spans, .. }
                | Block::Quote { spans, .. } => {
                    bytes += spans.capacity() * std::mem::size_of::<Span>();
                }
                Block::Divider => {}
                Block::Table(table) => {
                    bytes += table.aligns.capacity() * std::mem::size_of::<CellAlign>();
                    bytes += table.rows.capacity() * std::mem::size_of::<Vec<Cell>>();
                    for row in &table.rows {
                        bytes += row.capacity() * std::mem::size_of::<Cell>();
                        for cell in row {
                            bytes += cell.spans.capacity() * std::mem::size_of::<Span>();
                        }
                    }
                }
            }
        }
        bytes
    }
}

const INLINE_MARKERS: [char; 4] = ['`', '*', '_', '['];

fn has_markup(text: &str) -> bool {
    text.contains(INLINE_MARKERS)
}

/// 链接只产出可读文本区间，不生成可点击控件。
fn parse_link(rest: &str) -> Option<((usize, usize), (usize, usize), usize)> {
    let close = rest[1..].find(']')? + 1;
    let label = &rest[1..close];
    if label.is_empty() || label.contains('\n') {
        return None;
    }
    let url_part = rest.get(close + 1..)?.strip_prefix('(')?;
    let url_end = url_part.find(')')?;
    let url = &url_part[..url_end];
    if url.is_empty() || url.contains('\n') {
        return None;
    }
    let url_start = close + 2;
    Some(((1, close), (url_start, url_start + url_end), url_start + url_end + 1))
}

/// 解析一行内的强调、行内代码与链接；未闭合或流式半截标记照原样留作普通文本。
fn parse_inline(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut start = 0;
    let mut cursor = 0;
    while let Some(pos) = text[cursor..].find(INLINE_MARKERS) {
        let at = cursor + pos;
        let rest = &text[at..];
        let marker = &rest[..1];
        if marker == "[" {
            if let Some(((label_start, label_end), (url_start, url_end), after)) = parse_link(rest) {
                if start < at {
                    spans.push(Span { start: start as u32, end: at as u32, kind: InlineKind::Plain });
                }
                let (label_start, label_end) = (at + label_start, at + label_end);
                let (url_start, url_end) = (at + url_start, at + url_end);
                spans.push(Span {
                    start: label_start as u32,
                    end: label_end as u32,
                    kind: InlineKind::LinkLabel,
                });
                if text[label_start..label_end] != text[url_start..url_end] {
                    spans.push(Span {
                        start: url_start as u32,
                        end: url_end as u32,
                        kind: InlineKind::LinkUrl,
                    });
                }
                cursor = at + after;
                start = cursor;
                continue;
            }
            cursor = at + 1;
            continue;
        }
        let width = if marker != "`" && rest[1..].starts_with(marker) {
            2
        } else {
            1
        };
        let mark = &rest[..width];
        cursor = at + width;
        if marker == "_" && text[..at].ends_with(char::is_alphanumeric) {
            continue;
        }
        let Some((body, after)) = text[cursor..].split_once(mark) else {
            continue;
        };
        if body.is_empty()
            || body.contains('\n')
            || (marker != "`" && body != body.trim())
            || (marker == "_" && after.starts_with(char::is_alphanumeric))
        {
            continue;
        }
        if start < at {
            spans.push(Span { start: start as u32, end: at as u32, kind: InlineKind::Plain });
        }
        let body_end = cursor + body.len();
        let kind = if marker == "`" {
            InlineKind::Code
        } else if width == 2 {
            InlineKind::Strong
        } else {
            InlineKind::Italic
        };
        spans.push(Span { start: cursor as u32, end: body_end as u32, kind });
        cursor = text.len() - after.len();
        start = cursor;
    }
    if start < text.len() {
        spans.push(Span { start: start as u32, end: text.len() as u32, kind: InlineKind::Plain });
    }
    spans
}

fn line_content_end(text: &str, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = end;
    if at > 0 && bytes[at - 1] == b'\n' {
        at -= 1;
    }
    if at > 0 && bytes[at - 1] == b'\r' {
        at -= 1;
    }
    at
}

fn trim_range(bytes: &[u8], mut start: usize, mut end: usize) -> (usize, usize) {
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    (start, end)
}

/// GFM 表格行拆成去空白的单元格区间（相对该行内容）。
fn split_cells(raw: &str) -> Vec<(usize, usize)> {
    let bytes = raw.as_bytes();
    let (mut start, mut end) = (0, bytes.len());
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    while end > start && bytes[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if start < end && bytes[start] == b'|' {
        start += 1;
    }
    if end > start && bytes[end - 1] == b'|' {
        end -= 1;
    }
    let mut ranges = Vec::new();
    let mut cell_start = start;
    for i in start..end {
        if bytes[i] == b'|' {
            ranges.push(trim_range(bytes, cell_start, i));
            cell_start = i + 1;
        }
    }
    ranges.push(trim_range(bytes, cell_start, end));
    ranges
}

fn delimiter_cells(raw: &str) -> Option<Vec<CellAlign>> {
    let bytes = raw.as_bytes();
    let ranges = split_cells(raw);
    if ranges.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        if start == end {
            return None;
        }
        let cell = &bytes[start..end];
        let left = cell[0] == b':';
        let right = cell[cell.len() - 1] == b':';
        let from = usize::from(left);
        let to = cell.len().saturating_sub(usize::from(right));
        if from >= to || !cell[from..to].iter().all(|&b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => CellAlign::Center,
            (false, true) => CellAlign::End,
            _ => CellAlign::Start,
        });
    }
    Some(aligns)
}

fn make_cell(raw: &str, raw_start: usize, a: usize, b: usize) -> Cell {
    let body = &raw[a..b];
    let markup = has_markup(body);
    Cell {
        start: raw_start + a,
        end: raw_start + b,
        spans: if markup { parse_inline(body) } else { Vec::new() },
        markup,
    }
}

fn parse_table(text: &str, lines: &[(usize, usize)], i: usize) -> Option<(Table, usize)> {
    let (header_start, header_end) = lines[i];
    let header_raw = &text[header_start..line_content_end(text, header_end)];
    if !header_raw.contains('|') {
        return None;
    }
    let (delim_start, delim_end) = *lines.get(i + 1)?;
    let delim_raw = &text[delim_start..line_content_end(text, delim_end)];
    let aligns = delimiter_cells(delim_raw)?;
    let header_ranges = split_cells(header_raw);
    if header_ranges.len() != aligns.len() {
        return None;
    }
    let cols = aligns.len();
    let header = header_ranges
        .iter()
        .map(|&(a, b)| make_cell(header_raw, header_start, a, b))
        .collect();
    let mut rows = vec![header];
    let mut next = i + 2;
    while next < lines.len() {
        let (start, end) = lines[next];
        let raw = &text[start..line_content_end(text, end)];
        let trimmed = raw.trim();
        if trimmed.is_empty() || !trimmed.contains('|') {
            break;
        }
        let ranges = split_cells(raw);
        let mut row = Vec::with_capacity(cols);
        for c in 0..cols {
            let (a, b) = ranges.get(c).copied().unwrap_or((0, 0));
            row.push(make_cell(raw, start, a, b));
        }
        rows.push(row);
        next += 1;
    }
    Some((Table { cols, aligns, rows }, next))
}

fn push_paragraph(text: &str, start: usize, end: usize, blocks: &mut Vec<Block>) {
    let raw = &text[start..end];
    let trimmed = raw.trim_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return;
    }
    let body_start = start + (raw.len() - raw.trim_start_matches(['\r', '\n']).len());
    let body_end = body_start + trimmed.len();
    let body = &text[body_start..body_end];
    let markup = has_markup(body);
    blocks.push(Block::Paragraph {
        start: body_start,
        end: body_end,
        spans: if markup { parse_inline(body) } else { Vec::new() },
        markup,
    });
}

fn parse_prose(text: &str) -> ProseLayout {
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        lines.push((offset, offset + line.len()));
        offset += line.len();
    }
    let mut blocks = Vec::new();
    let mut plain: Option<usize> = None;
    let mut i = 0;
    while i < lines.len() {
        let (start, end) = lines[i];
        if let Some((table, next)) = parse_table(text, &lines, i) {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            blocks.push(Block::Table(table));
            i = next;
            continue;
        }
        let raw = &text[start..line_content_end(text, end)];
        match classify(raw) {
            Line::Plain => {
                // 空行结束当前段落，后续段落单独成块并套用段落间距。
                if raw.trim().is_empty() {
                    if let Some(plain_start) = plain.take() {
                        push_paragraph(text, plain_start, start, &mut blocks);
                    }
                } else {
                    plain.get_or_insert(start);
                }
            }
            Line::Heading(title) => {
                if let Some(plain_start) = plain.take() {
                    push_paragraph(text, plain_start, start, &mut blocks);
                }
                let title_start = start + raw.len() - title.len();
                let title_end = title_start + title.len();
                blocks.push(Block::Heading {
                    start: title_start,
                    end: title_end,
                    spans: parse_inline(&text[title_start..title_end]),
                });
            }
            Line::Item(marker, body) => {
                if let Some(plain_start) = plain.take() {
                    push_paragraph(text, plain_start, start, &mut blocks);
                }
                let left = raw.trim_start_matches(' ');
                let left_offset = raw.len() - left.len();
                let body_start = start + raw.len() - body.len();
                let body_end = body_start + body.len();
                let marker = match marker {
                    "•" => MarkerKind::Symbol("•"),
                    "☐" => MarkerKind::Symbol("☐"),
                    "☑" => MarkerKind::Symbol("☑"),
                    _ => MarkerKind::Source {
                        start: start + left_offset,
                        end: start + left_offset + marker.len(),
                    },
                };
                let body_text = &text[body_start..body_end];
                let markup = has_markup(body_text);
                blocks.push(Block::Item {
                    marker,
                    start: body_start,
                    end: body_end,
                    spans: if markup { parse_inline(body_text) } else { Vec::new() },
                    markup,
                });
            }
            Line::Quote(body) => {
                if let Some(plain_start) = plain.take() {
                    push_paragraph(text, plain_start, start, &mut blocks);
                }
                let body_start = start + raw.len() - body.len();
                let body_end = body_start + body.len();
                let body_text = &text[body_start..body_end];
                let markup = has_markup(body_text);
                blocks.push(Block::Quote {
                    start: body_start,
                    end: body_end,
                    spans: if markup { parse_inline(body_text) } else { Vec::new() },
                    markup,
                });
            }
            Line::Divider => {
                if let Some(plain_start) = plain.take() {
                    push_paragraph(text, plain_start, start, &mut blocks);
                }
                blocks.push(Block::Divider);
            }
        }
        i += 1;
    }
    if let Some(plain_start) = plain.take() {
        push_paragraph(text, plain_start, text.len(), &mut blocks);
    }
    ProseLayout { blocks }
}

fn render_runs(t: &mut RichTextUi<'_, '_, ()>, text: &str, spans: &[Span], heading: bool) {
    for span in spans {
        let body = &text[span.start as usize..span.end as usize];
        match span.kind {
            InlineKind::Plain => {
                let run = t.text(body);
                if heading {
                    run.font_weight(FontWeight::SEMIBOLD);
                }
            }
            InlineKind::Strong => {
                // 重点用 600 半粗，不用 700 粗黑。
                t.text(body).font_weight(FontWeight::SEMIBOLD);
            }
            InlineKind::Italic => {
                let run = t.italic(body);
                if heading {
                    run.font_weight(FontWeight::SEMIBOLD);
                }
            }
            InlineKind::Code => {
                let run = t.code(body);
                if heading {
                    run.font_weight(FontWeight::SEMIBOLD);
                }
            }
            InlineKind::LinkLabel => {
                // 只作强调文本，不注册可点击链接，也不打开浏览器。
                t.text(body).font_weight(FontWeight::SEMIBOLD);
            }
            InlineKind::LinkUrl => {
                t.text(" (").muted();
                t.text(body).muted();
                t.text(")").muted();
            }
        }
    }
}

#[cfg(test)]
pub(super) fn prose(ui: &mut Ui<'_>, text: &str) {
    let mut cache = Typeset::default();
    prose_cached(ui, &mut cache, text);
}

pub(in crate::ai) fn prose_cached(ui: &mut Ui<'_>, cache: &mut Typeset, text: &str) {
    let key = CacheKey::prose(text, Conditions::of(ui));
    if !cache.entries.contains_key(&key) {
        let layout = parse_prose(text);
        let bytes = layout.bytes(text.len());
        if bytes > CACHE_LIMIT {
            render_prose(ui, text, &layout);
            return;
        }
        cache.store(key, EntryData::Prose(layout), bytes);
    }
    let Some(EntryData::Prose(layout)) = cache.lookup(&key) else { return };
    render_prose(ui, text, layout);
}

fn render_prose(ui: &mut Ui<'_>, text: &str, layout: &ProseLayout) {
    if layout.blocks.is_empty() {
        return;
    }
    let base = ui.theme().font_size;
    // 独立零间距容器承载块间距，避免外层回答栏的 gap 叠加每一块。
    ui.column().w_fill().gap(0).children(|ui| {
        let mut prev: Option<BlockKind> = None;
        for block in &layout.blocks {
            let kind = block.kind();
            let mt = prev.map_or(0.0, |p| block_gap(p, kind, base));
            match block {
                Block::Paragraph { start, end, spans, markup } => {
                    paragraph(ui, &text[*start..*end], spans, *markup, None, mt);
                }
                // 标题与正文同字号，仅保留半粗（见 `render_runs`）；非首块上加 1.5×base。
                Block::Heading { start, end, spans } => {
                    let title = &text[*start..*end];
                    // 无行内标记时走文本标签，复用 CPUI 的跨帧测量缓存。
                    if matches!(spans.as_slice(), [Span { kind: InlineKind::Plain, .. }]) {
                        ui.text(title)
                            .w_fill()
                            .selectable()
                            .font_weight(FontWeight::SEMIBOLD)
                            .mt(mt);
                    } else {
                        ui.rich_text(|t| render_runs(t, title, spans, true))
                            .w_fill()
                            .selectable()
                            .mt(mt);
                    }
                }
                Block::Item { marker, start, end, spans, markup } => {
                    let (marker, chars) = match marker {
                        MarkerKind::Symbol(symbol) => (*symbol, symbol.chars().count() as f32),
                        MarkerKind::Source { start, end } => {
                            let source = &text[*start..*end];
                            (source, source.chars().count() as f32)
                        }
                    };
                    // 符号列右对齐：宽度按主题正文字号（已含 text_scale）与标记字符数取，
                    // 三位及以上序号也不挤换行。
                    let marker_w = (base * (chars * 0.62).max(1.45)).round();
                    let accent = ui.theme().accent;
                    let muted = ui.theme().muted_foreground;
                    ui.row().w_fill().items_start().pl(5).gap(8).mt(mt).children(|ui| {
                        let marker_el = ui
                            .text(marker)
                            .w(marker_w)
                            .text_align(Align::End)
                            .tabular_nums(true)
                            .font_semibold();
                        if marker == "☑" {
                            marker_el.text_color(accent);
                        } else {
                            marker_el.text_color(muted);
                        }
                        paragraph(ui, &text[*start..*end], spans, *markup, None, 0.0);
                    });
                }
                Block::Quote { start, end, spans, markup } => {
                    let bar_w = (base * 0.25).round().max(3.0);
                    let rule = ui.theme().border_strong;
                    ui.row().w_fill().mt(mt).gap(base).muted().children(|ui| {
                        ui.column()
                            .w(bar_w)
                            .h_fill()
                            .rounded(bar_w / 2.0)
                            .bg(rule)
                            .children(|_| {});
                        paragraph(ui, &text[*start..*end], spans, *markup, None, 0.0);
                    });
                }
                Block::Divider => {
                    render_divider(ui, mt, base);
                }
                Block::Table(table) => {
                    render_table(ui, text, table, mt, base);
                }
            }
            prev = Some(kind);
        }
    });
}

fn paragraph(ui: &mut Ui<'_>, text: &str, spans: &[Span], markup: bool, align: Option<Align>, mt: f32) {
    if text.is_empty() {
        return;
    }
    // 不设 text_size / line_height，沿用主题默认正文字号与 CPUI 默认行距（1.5 倍）。
    if markup {
        let rich = ui.rich_text(|t| render_runs(t, text, spans, false))
            .w_fill()
            .selectable()
            .mt(mt);
        if let Some(align) = align {
            rich.text_align(align);
        }
    } else {
        let node = ui.text(text).w_fill().selectable().mt(mt);
        if let Some(align) = align {
            node.text_align(align);
        }
    }
}

fn render_divider(ui: &mut Ui<'_>, mt: f32, base: f32) {
    let thickness = (base * 0.25).round().max(1.0);
    let line = ui.theme().border_strong;
    ui.column().w_fill().mt(mt).children(|ui| {
        ui.column().w_fill().h(thickness).rounded(1).bg(line).children(|_| {});
    });
}

fn display_weight(text: &str) -> f32 {
    text.chars()
        .map(|c| if c.is_ascii() { 0.62 } else { 1.0 })
        .sum::<f32>()
        .clamp(4.0, 18.0)
}

fn cell_content(ui: &mut Ui<'_>, text: &str, cell: &Cell, header: bool, align: Align) {
    if text.is_empty() {
        return;
    }
    if cell.markup {
        ui.rich_text(|t| render_runs(t, text, &cell.spans, header))
            .w_fill()
            .selectable()
            .text_align(align);
    } else if header {
        ui.text(text)
            .w_fill()
            .selectable()
            .text_align(align)
            .font_weight(FontWeight::SEMIBOLD);
    } else {
        ui.text(text).w_fill().selectable().text_align(align);
    }
}

fn render_table(ui: &mut Ui<'_>, text: &str, table: &Table, mt: f32, base: f32) {
    let cols = table.cols.max(1);
    let mut weights = vec![1.0_f32; cols];
    for row in &table.rows {
        for (index, cell) in row.iter().enumerate().take(cols) {
            weights[index] = weights[index].max(display_weight(&text[cell.start..cell.end]));
        }
    }
    let total: f32 = weights.iter().sum();
    let usable = (ui.available_width() - 2.0).max(60.0);
    let widths: Vec<f32> = weights.iter().map(|w| usable * w / total).collect();
    let t = ui.theme();
    let dark = t.is_dark();
    let frame = t.foreground.alpha(if dark { 0.14 } else { 0.11 });
    let header_bg = t.foreground.alpha(if dark { 0.06 } else { 0.04 });
    let row_line = t.foreground.alpha(if dark { 0.09 } else { 0.07 });
    let pad_x = (base * 0.8).round();
    let pad_y = (base * 0.5).round();
    ui.column()
        .w_fill()
        .gap(0)
        .border(1, frame)
        .rounded(6)
        .mt(mt)
        .children(|ui| {
            for (index, row) in table.rows.iter().enumerate() {
                let mut row_el = ui.row().w_fill().items_start();
                if index == 0 {
                    row_el = row_el.bg(header_bg).rounded_t(5);
                }
                row_el.children(|ui| {
                    for col in 0..cols {
                        let width = widths.get(col).copied().unwrap_or(0.0);
                        let align = match table.aligns.get(col).copied().unwrap_or(CellAlign::Start) {
                            CellAlign::Start => Align::Start,
                            CellAlign::Center => Align::Center,
                            CellAlign::End => Align::End,
                        };
                        ui.column().w(width).px(pad_x).py(pad_y).children(|ui| {
                            if let Some(cell) = row.get(col) {
                                cell_content(ui, &text[cell.start..cell.end], cell, index == 0, align);
                            }
                        });
                    }
                });
                if index + 1 < table.rows.len() {
                    ui.column().w_fill().h(1).bg(row_line).children(|_| {});
                }
            }
        });
}

#[test]
fn markdown_line_markers_require_real_boundaries() {
    assert_eq!(classify("## 你好"), Line::Heading("你好"));
    assert_eq!(classify("  - 项"), Line::Item("•", "项"));
    assert_eq!(classify("10. 项"), Line::Item("10.", "项"));
    assert_eq!(classify("> 引用"), Line::Quote("引用"));
    for raw in ["#标签", "12.3 元", "-. 项", "    - 缩进代码", "**重点**"] {
        assert_eq!(classify(raw), Line::Plain);
    }
}

#[test]
fn prose_and_code_sizes_follow_theme_font_size_and_text_scale() {
    use cpui::{App, Context, Offscreen};
    // 与侧栏会话标签同样的默认 `ui.text`：正文、标题、默认等宽参照与 code_block 同框离屏渲染，
    // 直接用节点边界比较实际渲染的字高与字宽，而不是只校对主题字段。
    struct TypeApp;
    impl App for TypeApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            // gap 9 与回答栏一致，便于核对标题上间距。
            ui.column().w(420).h_fill().p(12).gap(9).items_start().children(|ui| {
                ui.text("Reference text");
                prose(ui, "Body paragraph");
                prose(ui, "\n# Heading text");
                prose(ui, "Lead line\n# Sub heading");
                ui.text("let x = 42;").mono();
                code_block_mode(ui, "rs", "let x = 42;", false);
            });
        }
    }
    let mut reference_heights = Vec::new();
    for (mut theme, scale) in [
        (Theme::light().with_font_size(14.0), 1.0),
        (Theme::light().with_font_size(14.0), 1.5),
        (Theme::dark().with_font_size(13.0), 1.0),
        (Theme::dark().with_font_size(16.0), 1.0),
    ] {
        theme.motion = 0.0;
        let effective = theme.with_text_scale(scale);
        let mut ctx = Context::new(theme);
        ctx.set_system_text_scale(scale);
        let mut target = Offscreen::new(420.0, 400.0, 1.0).unwrap();
        let mut app = TypeApp;
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let tree = ctx.accessibility();
        let bounds = |value: &str| {
            tree.nodes
                .iter()
                .filter(|(_, n)| n.value() == Some(value))
                .filter_map(|(_, n)| n.bounds())
                .collect::<Vec<_>>()
        };
        let rect = |value: &str| {
            let rects = bounds(value);
            assert_eq!(rects.len(), 1, "未找到唯一节点：{value}");
            rects[0]
        };
        let case = format!("font {:.0} scale {scale}", effective.font_size);
        let (reference, body, heading) = (
            rect("Reference text"),
            rect("Body paragraph"),
            rect("Heading text"),
        );
        // 正文沿用默认正文字号，标题不放大（半粗字宽会变，所以比字高）。
        assert_eq!(body.height(), reference.height(), "正文应与默认标签同字号：{case}");
        assert_eq!(heading.height(), body.height(), "标题不应放大：{case}");
        // 段首标题（含开头空行）不加额外上间距；非段首标题在 prose 内增加 1.5×base 上间距。
        let (lead, sub) = (rect("Lead line"), rect("Sub heading"));
        let base = f64::from(effective.font_size);
        assert!(
            ((heading.y0 - body.y1) - 9.0).abs() < 0.01,
            "段首标题不应增加上间距：{case}"
        );
        assert!(
            ((sub.y0 - lead.y1) - base * 1.5).abs() < 0.1,
            "非段首标题应增加 1.5×base 上间距：{case}"
        );
        // 同一串的默认等宽参照与 code_block 代码行各一个节点，按 y 位置区分：下面的才是代码。
        let mut mono = bounds("let x = 42;");
        assert_eq!(mono.len(), 2, "应有等宽参照与代码行两个节点：{case}");
        mono.sort_by(|a, b| a.y0.total_cmp(&b.y0));
        let (reference_code, code) = (mono[0], mono[1]);
        let ratio = code.width() / reference_code.width();
        let expected = f64::from(effective.font_size_sm / effective.font_size);
        assert!(
            (ratio - expected).abs() < 0.04,
            "代码字宽应约为默认等宽参照的 {expected:.3}，实测 {ratio:.3}：{case}"
        );
        let expected_h = f64::from(code_line_height(&effective)) * f64::from(scale);
        assert!(
            (code.height() - expected_h).abs() < 0.01,
            "代码行高应为 {expected_h}，实测 {}：{case}",
            code.height()
        );
        reference_heights.push((effective.font_size, reference.height()));
    }
    // 参照字高确已随字号与缩放变化，否则上面的相等断言没有区分力。
    reference_heights.sort_by(|a, b| a.0.total_cmp(&b.0));
    for pair in reference_heights.windows(2) {
        assert!(
            pair[0].1 < pair[1].1,
            "默认标签字高应随字号与缩放增大：{reference_heights:?}"
        );
    }
}

#[test]
fn code_tokenizer_preserves_exact_text_and_classifies_tokens() {
    let rust_line = "  let count: Option<i32> = 42; // 注释 'a";
    let tokens = tokenize_line(rust_line, Lang::Rust);
    let rebuilt: String = tokens.iter().map(|(s, _)| *s).collect();
    assert_eq!(rebuilt, rust_line);
    assert!(tokens.contains(&("let", TokenKind::Keyword)));
    assert!(tokens.contains(&("Option", TokenKind::Type)));
    assert!(tokens.contains(&("42", TokenKind::Number)));
    assert!(tokens.contains(&("// 注释 'a", TokenKind::Comment)));

    let json_line = "  \"enabled\": true";
    let json_tokens = tokenize_line(json_line, Lang::Json);
    let rebuilt_json: String = json_tokens.iter().map(|(s, _)| *s).collect();
    assert_eq!(rebuilt_json, json_line);
    assert!(json_tokens.contains(&("\"enabled\"", TokenKind::Key)));
    assert!(json_tokens.contains(&("true", TokenKind::Keyword)));
}

#[test]
fn code_block_renders_multiline_and_long_line_without_overflow_in_both_themes() {
    use cpui::{App, Context, Offscreen, Theme};
    struct CodeApp {
        code: String,
    }
    impl App for CodeApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                code_block_mode(ui, "rs", &self.code, false);
            });
        }
    }
    let long_line = format!("let very_long_identifier = \"{}\";", "a".repeat(160));
    let sample = format!("fn main() {{\n    {long_line}\n}}\n");
    for mut theme in [Theme::light(), Theme::dark()] {
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(420.0, 400.0, 1.0).unwrap();
        let mut app = CodeApp {
            code: sample.clone(),
        };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let tree = ctx.accessibility();
        let labels: Vec<String> = tree
            .nodes
            .iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect();
        // 3 行代码应有行号 1、2、3 且第 2、3 行均未被单行截断吞掉。
        assert!(labels.iter().any(|s| s == "1"));
        assert!(labels.iter().any(|s| s == "2"));
        assert!(labels.iter().any(|s| s == "3"));
        assert!(labels.iter().any(|s| s.contains("fn main()")));
        assert!(labels.iter().any(|s| s.contains("very_long_identifier")));
        assert!(labels.iter().any(|s| s == "}"));
    }
}

#[test]
fn typeset_cache_reuses_and_invalidates_on_text_and_font_change() {
    use cpui::{App, Context, Offscreen, Theme};
    struct CacheApp {
        text: String,
        cache: Typeset,
    }
    impl App for CacheApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, &self.text);
            });
        }
    }
    let render = |app: &mut CacheApp, theme: Theme| {
        let mut theme = theme;
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(420.0, 400.0, 1.0).unwrap();
        ctx.frame(&mut target, app);
        ctx.frame(&mut target, app);
        ctx
    };
    let has_value = |ctx: &Context, value: &str| {
        ctx.accessibility()
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some(value))
    };
    let value_height = |ctx: &Context, value: &str| {
        let rect = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, node)| node.value() == Some(value))
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("未找到文本节点：{value}"));
        rect.height() as f32
    };
    let mut app = CacheApp {
        text: "第一段 **旧内容**".into(),
        cache: Typeset::default(),
    };
    let ctx = render(&mut app, Theme::light().with_font_size(14.0));
    assert_eq!(app.cache.entries.len(), 1);
    assert!(has_value(&ctx, "第一段 旧内容"), "初次渲染应看到原始文本");
    let small = value_height(&ctx, "第一段 旧内容");

    // 流式追加：文本变化后旧键不再命中，渲染反映新内容。
    app.text.push_str("，追加后继续显示。");
    let ctx = render(&mut app, Theme::light().with_font_size(14.0));
    assert_eq!(app.cache.entries.len(), 2);
    assert!(has_value(&ctx, "第一段 旧内容，追加后继续显示。"));
    assert!(!has_value(&ctx, "第一段 旧内容"));

    // 回到旧文本应直接复用已有条目，不新增缓存项。
    app.text = "第一段 **旧内容**".into();
    let _ctx = render(&mut app, Theme::light().with_font_size(14.0));
    assert_eq!(app.cache.entries.len(), 2);

    // 字号变化使键失效并重新解析，渲染尺寸跟随主题。
    let ctx = render(&mut app, Theme::light().with_font_size(24.0));
    assert_eq!(app.cache.entries.len(), 3);
    let large = value_height(&ctx, "第一段 旧内容");
    assert!(large > small, "字号变大后文本高度应增加：{small} -> {large}");
}

#[test]
fn gfm_table_tasks_divider_and_link_render_in_narrow_column() {
    use cpui::accesskit::Role;
    use cpui::{App, Context, Offscreen, Theme};
    struct GfmApp {
        text: String,
        cache: Typeset,
    }
    impl App for GfmApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, &self.text);
            });
        }
    }
    let long_cell = "很长的单元格内容用来验证窄栏自动换行而不撑破四百二十像素宽度限制";
    let input = format!(
        "| 名称 | 数量 | 备注 |\n|:---|---:|:---:|\n| 苹果 | 3 | {long_cell} |\n| 香蕉 | 12 | 短 |\n\n- [x] 已完成任务\n- [ ] 待办任务\n\n***\n\n参考[文档](https://example.com/path)说明"
    );
    // 四类 GFM 结构都进入解析布局，表格保留列对齐。
    let layout = parse_prose(&input);
    let table = layout
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Table(table) => Some(table),
            _ => None,
        })
        .expect("应解析出表格");
    assert_eq!(table.aligns, vec![CellAlign::Start, CellAlign::End, CellAlign::Center]);
    assert_eq!(table.rows.len(), 3);
    assert!(layout.blocks.iter().any(|block| matches!(block, Block::Divider)));
    assert_eq!(
        layout.blocks.iter().filter(|block| matches!(block, Block::Item { marker: MarkerKind::Symbol("☑"), .. })).count(),
        1
    );
    assert_eq!(
        layout.blocks.iter().filter(|block| matches!(block, Block::Item { marker: MarkerKind::Symbol("☐"), .. })).count(),
        1
    );
    let link = layout
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::Paragraph { spans, .. } if spans.iter().any(|span| span.kind == InlineKind::LinkLabel) => {
                Some(spans)
            }
            _ => None,
        })
        .expect("应解析出链接强调文本");
    assert!(link.iter().any(|span| span.kind == InlineKind::LinkUrl));

    let mut app = GfmApp { text: input, cache: Typeset::default() };
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(420.0, 800.0, 1.0).unwrap();
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let tree = ctx.accessibility();
    let values: Vec<&str> = tree.nodes.iter().filter_map(|(_, node)| node.value()).collect();
    let text = values.join("\n");
    for expected in [
        "名称", "数量", "备注", "苹果", "香蕉", "3", "12", long_cell,
        "☑", "已完成任务", "☐", "待办任务", "文档", "https://example.com/path",
    ] {
        assert!(text.contains(expected), "缺少渲染文本：{expected}\n{text}");
    }
    assert!(
        !text.contains("---") && !text.contains("***") && !text.contains("[x]"),
        "应渲染结构而非原始标记：{text}"
    );
    // 链接只作强调文本，不注册可点击链接角色。
    assert!(!tree.nodes.iter().any(|(_, node)| node.role() == Role::Link));
    // 420 像素窄栏内表格与链接不横向溢出。
    for (_, node) in &tree.nodes {
        if let Some(rect) = node.bounds() {
            assert!(
                rect.x1 <= 420.0 + 0.01,
                "节点超出窄栏右边界：{rect:?} {:?}",
                node.value()
            );
            assert!(rect.x0 >= -0.01, "节点超出窄栏左边界：{rect:?} {:?}", node.value());
        }
    }
}

#[test]
fn typeset_cache_stays_within_byte_limit_and_evicts_oldest() {
    let cond = Conditions {
        font_size: 14.0_f32.to_bits(),
        font_size_sm: 13.0_f32.to_bits(),
        text_scale: 1.0_f32.to_bits(),
    };
    let mut cache = Typeset::default();
    let payload = "x".repeat(700_000);
    let mut keys = Vec::new();
    for i in 0..8 {
        let text = format!("{i}:{payload}");
        let layout = parse_prose(&text);
        let bytes = layout.bytes(text.len());
        assert!(bytes <= CACHE_LIMIT, "单条估算不应超过上限：{bytes}");
        let key = CacheKey::prose(&text, cond);
        cache.store(key, EntryData::Prose(layout), bytes);
        keys.push(key);
        assert!(cache.bytes <= CACHE_LIMIT, "缓存总字节越界：{}", cache.bytes);
    }
    assert!(cache.entries.len() < keys.len(), "超限后应淘汰旧条目：{}", cache.entries.len());
    assert!(!cache.entries.contains_key(&keys[0]), "最旧条目应最先淘汰");
    assert!(cache.entries.contains_key(&keys[7]), "最新条目应保留");
    assert!(cache.bytes > 0 && cache.bytes <= CACHE_LIMIT);
}

#[test]
fn table_frame_header_row_lines_and_padding_follow_theme() {
    use cpui::{App, Context, Offscreen, Theme};
    struct TableApp {
        cache: Typeset,
    }
    const TEXT: &str = "| 模块 | 对齐 | 说明 |\n|:---|:---:|---:|\n| 渲染 | 居中 | 简短 |\n| 缓存 | 左对齐 | 简短 |";
    impl App for TableApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let bg = ui.theme().background;
            ui.column().w_fill().h_fill().bg(bg).p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, TEXT);
            });
        }
    }
    for mut theme in [Theme::light(), Theme::dark()] {
        theme.motion = 0.0;
        let t = theme;
        let base = t.font_size;
        let pad_x = f64::from((base * 0.8).round());
        let pad_y = f64::from((base * 0.5).round());
        let dark = t.is_dark();
        let border_alpha = if dark { 0.14 } else { 0.11 };
        let header_alpha = if dark { 0.06 } else { 0.04 };
        let line_alpha = if dark { 0.09 } else { 0.07 };
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(420.0, 300.0, 1.0).unwrap();
        let mut app = TableApp {
            cache: Typeset::default(),
        };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let tree = ctx.accessibility();
        let rect = |value: &str| {
            let rects: Vec<_> = tree
                .nodes
                .iter()
                .filter(|(_, n)| n.value() == Some(value))
                .filter_map(|(_, n)| n.bounds())
                .collect();
            assert_eq!(rects.len(), 1, "未找到唯一节点：{value}");
            rects[0]
        };
        let header = rect("模块");
        let header_row = rect("对齐");
        let body = rect("渲染");
        let case = if dark { "dark" } else { "light" };
        assert!(
            (header.x0 - 12.0 - pad_x).abs() < 0.5,
            "{case} 表头左内边距应为 round(0.8×base)={pad_x}，实测 {}",
            header.x0 - 12.0
        );
        assert!(
            (header.y0 - 12.0 - pad_y).abs() < 0.5,
            "{case} 表头上下内边距应为 round(0.5×base)={pad_y}，实测 {}",
            header.y0 - 12.0
        );
        assert!(
            (header_row.y0 - header.y0).abs() < 0.5,
            "{case} 表头各列应同行"
        );
        let snap = target.snapshot();
        let pixel = |x: usize, y: usize| -> [u8; 3] {
            let p = snap.pixels[y * snap.width as usize + x].to_be_bytes();
            [p[1], p[2], p[3]]
        };
        let over = |alpha: f32| -> [u8; 3] {
            let ch = |fg: f32, bg: f32| ((fg * alpha + bg * (1.0 - alpha)) * 255.0).round() as u8;
            [ch(t.foreground.r, t.background.r), ch(t.foreground.g, t.background.g), ch(t.foreground.b, t.background.b)]
        };
        let bg = [
            (t.background.r * 255.0).round() as u8,
            (t.background.g * 255.0).round() as u8,
            (t.background.b * 255.0).round() as u8,
        ];
        let close = |actual: [u8; 3], expected: [u8; 3], what: &str| {
            let ok = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2);
            assert!(ok, "{case} {what}：期望 {expected:?}，实测 {actual:?}");
        };
        let row_h = 2.0 * pad_y + header.height();
        let out_x = 12.0;
        let out_y = 12.0;
        let pad_sample_x = (out_x + (pad_x * 0.5).max(2.0)).round() as usize;
        let header_y = ((header.y0 + header.y1) * 0.5).round() as usize;
        let body_y = ((body.y0 + body.y1) * 0.5).round() as usize;
        // 外框 1px：扫相邻两列，避开圆角，抽取边框色。
        let border_expected = over(border_alpha);
        let x0 = out_x.round() as usize;
        let border_found = (x0 - 2..=x0 + 1)
            .any(|x| pixel(x, body_y).iter().zip(border_expected).all(|(a, e)| a.abs_diff(e) <= 2));
        assert!(border_found, "{case} 表格外框缺少 foreground alpha {border_alpha} 边框");
        close(pixel(pad_sample_x, header_y), over(header_alpha), "表头底色");
        close(pixel(pad_sample_x, body_y), bg, "表体单元格底色");
        let line1_y = (out_y + row_h).round() as usize;
        let line2_y = (out_y + row_h + 1.0 + row_h).round() as usize;
        let line_expected = over(line_alpha);
        for (index, y) in [line1_y, line2_y].into_iter().enumerate() {
            let found = (y.saturating_sub(2)..=y + 2).any(|y| {
                let p = pixel(pad_sample_x, y);
                p.iter().zip(line_expected).all(|(a, e)| a.abs_diff(e) <= 2)
            });
            assert!(
                found,
                "{case} 第 {} 条行间横线缺少 foreground alpha {line_alpha}（期望 y≈{y}）",
                index + 1
            );
        }
    }
}

#[test]
fn prose_block_spacing_matches_base_multiples_in_light_and_dark() {
    use cpui::{App, Context, Offscreen, Theme};
    struct SpaceApp {
        cache: Typeset,
    }
    const TEXT: &str = "# Title\nPara one\n\nPara two\n- item one\n- item two\nAfter list\n## Second\nAfter heading\n---\nAfter line\n> Quote line";
    impl App for SpaceApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).gap(0).children(|ui| {
                prose_cached(ui, &mut self.cache, TEXT);
            });
        }
    }
    for (mut theme, scale) in [
        (Theme::light().with_font_size(14.0), 1.0),
        (Theme::dark().with_font_size(14.0), 1.5),
        (Theme::dark().with_font_size(16.0), 1.0),
    ] {
        theme.motion = 0.0;
        let effective = theme.with_text_scale(scale);
        let base = f64::from(effective.font_size);
        let mut ctx = Context::new(theme);
        ctx.set_system_text_scale(scale);
        let mut target = Offscreen::new(420.0, 900.0, 1.0).unwrap();
        let mut app = SpaceApp {
            cache: Typeset::default(),
        };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let tree = ctx.accessibility();
        let rect = |value: &str| {
            let rects: Vec<_> = tree
                .nodes
                .iter()
                .filter(|(_, n)| n.value() == Some(value))
                .filter_map(|(_, n)| n.bounds())
                .collect();
            assert_eq!(rects.len(), 1, "未找到唯一节点：{value}");
            rects[0]
        };
        let gap = |a: &str, b: &str| rect(b).y0 - rect(a).y1;
        let case = format!("font {:.0} scale {scale}", effective.font_size);
        let close = |actual: f64, expected: f64, what: &str| {
            assert!(
                (actual - expected).abs() < 0.1,
                "{what}：期望 {expected:.2}，实测 {actual:.2}（{case}）"
            );
        };
        close(gap("Title", "Para one"), base, "标题下间距");
        close(gap("Para one", "Para two"), base, "段落间距");
        close(gap("Para two", "item one"), base, "段落与列表间距");
        close(gap("item one", "item two"), base * 0.25, "列表项间距");
        close(gap("item two", "After list"), base, "列表下间距");
        close(gap("After list", "Second"), base * 1.5, "非首块标题上间距");
        close(gap("Second", "After heading"), base, "非首块标题下间距");
        let thickness = (effective.font_size * 0.25).round().max(1.0) as f64;
        close(
            gap("After heading", "After line"),
            base * 3.0 + thickness,
            "分隔线上下间距",
        );
        close(gap("After line", "Quote line"), base, "引用块上间距");
    }
}

#[test]
#[ignore = "生成 560×460 浅色 GFM 对照截图到 target/verification/phase1/gfm2.png"]
fn gfm_light_snapshot_560x460() {
    use cpui::{App, Context, Offscreen, Theme};
    struct SnapshotApp {
        text: String,
        cache: Typeset,
    }
    impl App for SnapshotApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let bg = ui.theme().background;
            ui.column().w_fill().h_fill().bg(bg).p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, &self.text);
            });
        }
    }
    let text = "# 排版检查\n正文有 **加粗** 与 `行内代码`，以及[文档链接](https://ex.co)。\n- [x] 已完成渲染缓存\n- [ ] 待办主题复核\n第二组任务：\n- [x] 浅色截图已核对\n- [ ] 深色截图待主审\n---\n| 模块 | 对齐 | 说明 |\n|:---|:---:|---:|\n| 渲染 | 居中 | 这段很长的说明文字会在窄列里自动换行并保持单元格高度自然撑开 |\n| 缓存 | 左对齐 | 简短 |\n> 引用块正文用来检查左侧竖条的宽度和与文字的间距。";
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(560.0, 460.0, 1.0).unwrap();
    let mut app = SnapshotApp {
        text: text.into(),
        cache: Typeset::default(),
    };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let tree = ctx.accessibility();
    for (_, node) in &tree.nodes {
        if let Some(rect) = node.bounds() {
            assert!(
                rect.x0 >= -0.01 && rect.x1 <= 560.01,
                "节点横向溢出：{rect:?} {:?}",
                node.value()
            );
            assert!(
                rect.y0 >= -0.01 && rect.y1 <= 460.01,
                "截图内容纵向溢出：{rect:?} {:?}",
                node.value()
            );
        }
    }
    let snap = target.snapshot();
    assert_eq!((snap.width, snap.height), (560, 460));
    let rgba: Vec<u8> = snap
        .pixels
        .iter()
        .flat_map(|p| {
            let [a, r, g, b] = p.to_be_bytes();
            [r, g, b, a]
        })
        .collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target/verification/phase1/gfm2.png");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
}


#[test]
#[ignore = "手动复测长回答每帧耗时与内存，cargo test --locked -j 2 long_answer_frame_cost -- --ignored --nocapture"]
fn long_answer_frame_cost() {
    use cpui::{App, Context, Offscreen, Theme};
    use std::time::Instant;
    struct Bench {
        prose_text: String,
        code: String,
        typeset: Typeset,
    }
    impl App for Bench {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(720).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.typeset, &self.prose_text);
                code_block_mode_cached(ui, &mut self.typeset, "rs", &self.code, false);
            });
        }
    }
    let mut prose_text = String::new();
    for i in 0..120 {
        prose_text.push_str(&format!(
            "## 小节 {i}\n\n这是第 {i} 段正文，含 **重点** 和 `行内代码`，以及 `- 列表项` 说明。\n- 列表项 A{i}\n- 列表项 B{i}\n> 引用一段文字 {i}\n\n"
        ));
    }
    let mut code = String::new();
    for i in 0..300 {
        code.push_str(&format!(
            "    let value_{i}: usize = compute({i}) + \"text\\\"{}\".len();\n",
            i
        ));
    }
    let rss = || {
        std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default()
    };
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(1000.0, 800.0, 1.0).unwrap();
    let mut app = Bench {
        prose_text,
        code,
        typeset: Typeset::default(),
    };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let before = rss();
    let frames = 30;
    let start = Instant::now();
    for _ in 0..frames {
        ctx.frame(&mut target, &mut app);
    }
    let each = start.elapsed().as_secs_f64() * 1000.0 / frames as f64;
    println!(
        "长回答每帧 {each:.2} ms，RSS {} KB -> {} KB",
        before,
        rss()
    );
}
