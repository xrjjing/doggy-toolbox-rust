//! 仅排版围栏外的正文与围栏内代码高亮；原始 Markdown 留给复制、导出和后续对话。
use cpui::{Align, Color, FontWeight, RichTextUi, Scrollbar, Theme, Ui};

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
    gutter_bg: Color,
    code_bg: Color,
}

/// 代码块主体底色，卡片顶栏与底部共用同一底色。
pub(super) fn code_background(t: &Theme) -> Color {
    if t.is_dark() {
        t.background.mix(t.surface, 0.55)
    } else {
        t.surface.mix(t.muted, 0.22)
    }
}

impl Palette {
    fn from_theme(t: &Theme) -> Self {
        let code_bg = code_background(t);
        if t.is_dark() {
            Self {
                keyword: Color::hex(0xc084fc),
                ty: Color::hex(0x60a5fa),
                string: Color::hex(0x4ade80),
                comment: t.muted_foreground.alpha(0.85),
                number: Color::hex(0xfbbf24),
                key: Color::hex(0x38bdf8),
                gutter: t.muted_foreground.alpha(0.62),
                gutter_bg: t.muted.alpha(0.32),
                code_bg,
            }
        } else {
            Self {
                keyword: Color::hex(0x7c3aed),
                ty: Color::hex(0x2563eb),
                string: Color::hex(0x15803d),
                comment: t.muted_foreground.alpha(0.88),
                number: Color::hex(0xb45309),
                key: Color::hex(0x0369a1),
                gutter: t.muted_foreground.alpha(0.68),
                gutter_bg: t.muted.alpha(0.55),
                code_bg,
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

/// 渲染代码块主体：左侧等宽表格数字行号列 + 右侧水平可滚语法高亮代码区。
/// 每行各自占一行容器并共用精确行高，避免 `rich_text.truncate()` 把多行折叠为单行；
/// 同时按最长行像素宽放进横向滚动容器，保证长行不折行、不撑破窄屏布局且逐行可选中。
pub(super) fn code_block(ui: &mut Ui<'_>, raw_language: &str, code: &str) {
    let t = ui.theme();
    let palette = Palette::from_theme(&t);
    let lang = detect_lang(raw_language);
    // 去掉仅用于闭合围栏前的最后一个换行，避免多出一个空行号；空块保留 1 行。
    let display_code = code
        .strip_suffix("\r\n")
        .or_else(|| code.strip_suffix('\n'))
        .unwrap_or(code);
    let lines: Vec<&str> = if display_code.is_empty() {
        vec![""]
    } else {
        display_code
            .split('\n')
            .map(|l| l.trim_end_matches('\r'))
            .collect()
    };
    let line_count = lines.len();
    let digits = line_count.to_string().len().max(2);
    // 行号列是布局宽度，按主题小字档（已含 text_scale）的实际字宽推算。
    let gutter_w = (digits as f32) * (t.font_size_sm * 0.64) + 16.0;
    let line_h = code_line_height(&t);

    ui.row()
        .w_fill()
        .gap(0)
        .bg(palette.code_bg)
        .items_stretch()
        .children(|ui| {
            // 左侧行号列（独立不参与代码文本选中）
            ui.column()
                .w(gutter_w)
                .px(8)
                .py(10)
                .gap(0)
                .bg(palette.gutter_bg)
                .children(|ui| {
                    for n in 1..=line_count {
                        ui.text(n.to_string())
                            .mono()
                            .text_sm()
                            .line_height(line_h)
                            .tabular_nums(true)
                            .text_align(Align::End)
                            .text_color(palette.gutter)
                            .w_fill();
                    }
                });

            // 右侧高亮代码区：外层为水平滚动容器，内部逐行使用单行 `rich_text`，
            // 长行可横向滚动且不被窄窗口挤压或截断。
            ui.scroll()
                .flex_row()
                .w_fill()
                .scrollbar(Scrollbar::Hover)
                .children(|ui| {
                    ui.column().px(12).py(10).gap(0).children(|ui| {
                        for line in &lines {
                            if line.is_empty() {
                                ui.text(" ")
                                    .mono()
                                    .text_sm()
                                    .line_height(line_h);
                            } else {
                                ui.rich_text::<()>(|rt| {
                                    for (slice, kind) in tokenize_line(line, lang) {
                                        let run = rt.text(slice).mono();
                                        if let Some(color) = palette.color(kind) {
                                            let run = run.text_color(color);
                                            if kind == TokenKind::Comment {
                                                run.italic();
                                            }
                                        }
                                    }
                                })
                                .text_sm()
                                .line_height(line_h)
                                .truncate()
                                .selectable();
                            }
                        }
                    });
                });
        });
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
    if let Some((marker, body)) = left.split_once(char::is_whitespace) {
        if matches!(marker, "-" | "+" | "*") {
            return Line::Item("•", body.trim_start());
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

/// 同一段用一个可选中的富文本节点；行内代码不再解释强调符，流式半截标记照原样显示。
fn inline(t: &mut RichTextUi<'_, '_, ()>, text: &str, heading: bool) {
    let mut start = 0;
    let mut cursor = 0;
    while let Some(pos) = text[cursor..].find(['`', '*', '_']) {
        let at = cursor + pos;
        let rest = &text[at..];
        let marker = &rest[..1];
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
            let run = t.text(&text[start..at]);
            if heading {
                run.font_weight(FontWeight::SEMIBOLD);
            }
        }
        if marker == "`" {
            t.code(body);
        } else if width == 2 {
            // 重点用 600 半粗，不用 700 粗黑。
            t.text(body).font_weight(FontWeight::SEMIBOLD);
        } else {
            t.italic(body);
        }
        cursor = text.len() - after.len();
        start = cursor;
    }
    if start < text.len() {
        let run = t.text(&text[start..]);
        if heading {
            run.font_weight(FontWeight::SEMIBOLD);
        }
    }
}

pub(super) fn prose(ui: &mut Ui<'_>, text: &str) {
    // 合并连续普通行，长回复不必每行都创建控件，保留跨行选择。
    let mut plain = 0;
    let mut offset = 0;
    // 段首（忽略开头空行）的标题不加额外上间距。
    let mut started = false;
    for line in text.split_inclusive('\n') {
        let kind = classify(line.trim_end_matches(['\r', '\n']));
        let start = offset;
        offset += line.len();
        if kind == Line::Plain {
            continue;
        }
        let before = &text[plain..start];
        paragraph(ui, before);
        started |= !before.trim_matches(['\r', '\n']).is_empty();
        plain = offset;
        match kind {
            // 标题与正文同字号，仅保留半粗（见 `inline`），非段首标题再加 4px 上间距。
            Line::Heading(title) => {
                let heading = ui.rich_text(|t| inline(t, title, true))
                    .w_fill()
                    .selectable();
                if started {
                    heading.mt(4);
                }
            }
            Line::Item(marker, body) => {
                // 符号列右对齐：宽度按主题正文字号（已含 text_scale）与标记字符数取，
                // 三位及以上序号也不挤换行。
                let chars = marker.chars().count() as f32;
                let marker_w = (ui.theme().font_size * (chars * 0.62).max(1.45)).round();
                ui.row().w_fill().items_start().pl(5).gap(8).children(|ui| {
                    ui.text(marker)
                        .w(marker_w)
                        .text_align(Align::End)
                        .tabular_nums(true)
                        .font_semibold()
                        .muted();
                    paragraph(ui, body);
                });
            }
            Line::Quote(body) => {
                let rule = ui.theme().border_strong;
                ui.row().w_fill().gap(9).muted().children(|ui| {
                    ui.column()
                        .w(3)
                        .h_fill()
                        .rounded(2)
                        .bg(rule)
                        .children(|_| {});
                    paragraph(ui, body);
                });
            }
            Line::Plain => unreachable!(),
        }
        started = true;
    }
    paragraph(ui, &text[plain..]);
}

fn paragraph(ui: &mut Ui<'_>, text: &str) {
    let text = text.trim_matches(['\r', '\n']);
    if text.is_empty() {
        return;
    }
    // 不设 text_size / line_height，沿用主题默认正文字号与 CPUI 默认行距（1.5 倍）。
    if text.contains(['*', '_', '`']) {
        ui.rich_text(|t| inline(t, text, false))
            .w_fill()
            .selectable();
    } else {
        ui.text(text).w_fill().selectable();
    }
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
                code_block(ui, "rs", "let x = 42;");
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
        // 段首标题（含开头空行）不加额外上间距；非段首标题在 gap 9 外再加 4px。
        let (lead, sub) = (rect("Lead line"), rect("Sub heading"));
        assert!(
            ((heading.y0 - body.y1) - 9.0).abs() < 0.01,
            "段首标题不应增加上间距：{case}"
        );
        assert!(
            ((sub.y0 - lead.y1) - 13.0).abs() < 0.01,
            "非段首标题应比 gap 多 4px 上间距：{case}"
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
                code_block(ui, "rs", &self.code);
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
