//! 仅排版围栏外的正文与围栏内代码高亮；原始 Markdown 留给复制、导出和后续对话。
use crate::images::Source;
use cpui::{Align, Bitmap, Color, FontWeight, IconName as Icon, RichTextUi, Scrollbar, Theme, Ui, Waker};
use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;

#[path = "math.rs"]
mod math;

/// 代码块的字号沿用主题小字档，行高取小字档设计值的 1.6 倍（默认 19），并随行距偏好等比缩放。
/// `Theme` 的 `font_size_sm` 已折入 `text_scale`，而 `.line_height()` 会再乘一次，
/// 所以先除掉缩放，仅由 CPUI 施加一次；正文与标题则不设字号，直接沿用主题默认正文字号。
fn code_line_height(t: &Theme) -> f32 {
    let ratio = crate::desktop::line_spacing() / crate::desktop::DEFAULT_LINE_SPACING;
    (t.font_size_sm / t.text_scale * 1.6 * ratio).round()
}

/// 正文默认沿用 CPUI 的 1.5 倍行距；偏好为默认 1.25 时不设显式行高，保持既有像素布局，
/// 调整后按相对基准等比设置（返回值已除去 text_scale，避免 `.line_height()` 重复缩放）。
fn prose_line_height(t: &Theme) -> Option<f32> {
    let spacing = crate::desktop::line_spacing();
    if (spacing - crate::desktop::DEFAULT_LINE_SPACING).abs() < 0.001 {
        return None;
    }
    Some(t.font_size / t.text_scale * 1.5 * (spacing / crate::desktop::DEFAULT_LINE_SPACING))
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
    line_spacing: u32,
}

impl Conditions {
    fn of(ui: &Ui<'_>) -> Self {
        let t = ui.theme();
        Self {
            font_size: t.font_size.to_bits(),
            font_size_sm: t.font_size_sm.to_bits(),
            text_scale: t.text_scale.to_bits(),
            line_spacing: crate::desktop::line_spacing().to_bits(),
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
    line_spacing: u32,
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
            line_spacing: c.line_spacing,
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
            line_spacing: c.line_spacing,
        }
    }
}

pub(in crate::ai) fn content_hash(text: &str) -> u64 {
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

/// 图片显示上限（逻辑像素）。
const IMAGE_MAX_W: f32 = 420.0;
const IMAGE_MAX_H: f32 = 320.0;
/// 取样按屏幕缩放放大到最多 840 像素，同时留在内存里的已解码图片数有上限。
const IMAGE_SAMPLE_MAX: f32 = 840.0;
const IMAGE_CACHE: usize = 3;

enum ImageState {
    Loading,
    Ready(Bitmap),
    Failed,
}

/// 正文图片：相对路径按会话 cwd 解析，解码与降采样交给 `crate::images`，都在后台线程。
#[derive(Default)]
struct ImageCache {
    base: Option<PathBuf>,
    entries: HashMap<PathBuf, ImageState>,
    order: VecDeque<PathBuf>,
    /// 正文图片点击结果，由渲染层取走后打开查看器。
    clicked: Option<PathBuf>,
    channel: Option<(
        mpsc::Sender<(PathBuf, Result<Bitmap, String>)>,
        mpsc::Receiver<(PathBuf, Result<Bitmap, String>)>,
    )>,
}

impl ImageCache {
    /// 绝对路径只要求是本机已有文件；相对路径不许 `..`，解析后仍须在会话 cwd 内。
    fn resolve(&self, raw: &str) -> Option<PathBuf> {
        let path = Path::new(raw.trim());
        if path.as_os_str().is_empty() {
            return None;
        }
        let file = if path.is_absolute() {
            path.to_path_buf()
        } else {
            let mut rel = PathBuf::new();
            for part in path.components() {
                match part {
                    Component::Normal(part) => rel.push(part),
                    Component::CurDir => {}
                    _ => return None,
                }
            }
            Path::new(self.base.as_deref()?).join(rel)
        };
        let file = file.canonicalize().ok()?;
        if !file.is_file() {
            return None;
        }
        if !path.is_absolute() {
            let root = self.base.as_deref()?.canonicalize().ok()?;
            if !file.starts_with(root) {
                return None;
            }
        }
        Some(file)
    }

    /// 取图片状态；首见即在后台解码，完成后由 `Waker` 唤醒重绘。
    fn sync(&mut self, path: &Path, sample: u32, waker: &Waker) -> &ImageState {
        let finished: Vec<(PathBuf, Result<Bitmap, String>)> =
            self.channel.as_ref().map(|(_, rx)| rx.try_iter().collect()).unwrap_or_default();
        for (done, result) in finished {
            self.remember(done, result);
        }
        if !self.entries.contains_key(path) {
            self.entries.insert(path.to_path_buf(), ImageState::Loading);
            if self.channel.is_none() {
                let (tx, rx) = mpsc::channel();
                self.channel = Some((tx, rx));
            }
            let Some((tx, _)) = self.channel.as_ref() else { return &ImageState::Loading };
            let (tx, waker, file) = (tx.clone(), waker.clone(), path.to_path_buf());
            std::thread::spawn(move || {
                let result = Source::File(file.clone()).load(sample);
                let _ = tx.send((file, result));
                waker.wake();
            });
        }
        self.entries.get(path).unwrap_or(&ImageState::Loading)
    }

    /// 记下后台结果；只会保留最近若干张已解码位图，超出按最旧淘汰。
    fn remember(&mut self, path: PathBuf, result: Result<Bitmap, String>) {
        match result {
            Ok(bitmap) => {
                self.order.retain(|old| old != &path);
                self.order.push_back(path.clone());
                while self.order.len() > IMAGE_CACHE {
                    if let Some(old) = self.order.pop_front() {
                        self.entries.remove(&old);
                    }
                }
                self.entries.insert(path, ImageState::Ready(bitmap));
            }
            Err(_) => {
                self.entries.insert(path, ImageState::Failed);
            }
        }
    }
}

/// 跨帧存活的正文解析与代码分词缓存：按内容哈希与排版条件索引，总字节超限按最旧淘汰。
#[derive(Default)]
pub(in crate::ai) struct Typeset {
    entries: HashMap<CacheKey, Entry>,
    order: VecDeque<CacheKey>,
    bytes: usize,
    /// `<details>` 手动展开状态；只存用户真正切换过的块，不进字节淘汰。
    folds: FoldState,
    /// 正文图片，与折叠状态同样跨帧留在 `Typeset` 里。
    images: RefCell<ImageCache>,
}

/// 正文渲染前写入会话 cwd：相对路径的图片按它解析，`..` 与 cwd 外的路径一律拒绝。
pub(in crate::ai) fn set_image_base(cache: &mut Typeset, base: &str) {
    let images = cache.images.get_mut();
    if images.base.as_deref() != Some(Path::new(base)) {
        // 换会话目录后旧结论作废，避免把上一个目录的解析结果当成当前会话的。
        images.base = Some(PathBuf::from(base));
        images.entries.clear();
        images.order.clear();
        images.clicked = None;
    }
}

/// 查看器里的一张正文图片；`alt` 是 Markdown 替代文本，可能为空。
pub(super) struct ViewerImage {
    pub path: PathBuf,
    pub alt: String,
}

/// 查看器取图片的状态，与正文图片共用同一套后台解码与缓存。
pub(super) enum ViewerImageState {
    Loading,
    Failed,
    Ready(Bitmap),
}

/// 取走本帧正文图片的点击路径。
pub(super) fn take_image_click(cache: &Typeset) -> Option<PathBuf> {
    cache.images.borrow_mut().clicked.take()
}

/// 按 question → answer 的文档顺序收集可解析的正文图片，递归 details，按规范路径去重。
pub(super) fn turn_images(cache: &Typeset, question: &str, answer: &str) -> Vec<ViewerImage> {
    let images = cache.images.borrow();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    collect_images(question, &images, &mut out, &mut seen);
    collect_images(answer, &images, &mut out, &mut seen);
    out
}

/// 取查看器图片；路径来自 `turn_images` 的 safe resolve，复用现有 ImageCache/后台解码。
pub(super) fn viewer_image(cache: &mut Typeset, path: &Path, ui: &mut Ui<'_>) -> ViewerImageState {
    if !path.is_absolute() || !path.is_file() {
        return ViewerImageState::Failed;
    }
    let sample = image_sample(ui);
    let waker = ui.waker();
    match cache.images.get_mut().sync(path, sample, &waker) {
        ImageState::Loading => ViewerImageState::Loading,
        ImageState::Failed => ViewerImageState::Failed,
        ImageState::Ready(bitmap) => ViewerImageState::Ready(bitmap.clone()),
    }
}

fn collect_images(
    text: &str,
    cache: &ImageCache,
    out: &mut Vec<ViewerImage>,
    seen: &mut HashSet<PathBuf>,
) {
    let mut rest = text;
    loop {
        if let Some(block) = super::next_block(rest) {
            collect_prose_images(block.before, cache, out, seen);
            rest = &rest[block.consumed..];
            continue;
        }
        collect_prose_images(rest, cache, out, seen);
        break;
    }
}

fn collect_prose_images(
    text: &str,
    cache: &ImageCache,
    out: &mut Vec<ViewerImage>,
    seen: &mut HashSet<PathBuf>,
) {
    let layout = parse_prose(text);
    collect_block_images(text, &layout.blocks, cache, out, seen);
}

fn collect_block_images(
    text: &str,
    blocks: &[Block],
    cache: &ImageCache,
    out: &mut Vec<ViewerImage>,
    seen: &mut HashSet<PathBuf>,
) {
    for block in blocks {
        match block {
            Block::Image { alt, path } => {
                let raw = &text[path.0..path.1];
                let Some(file) = cache.resolve(raw) else { continue };
                if !seen.insert(file.clone()) {
                    continue;
                }
                out.push(ViewerImage {
                    path: file,
                    alt: text[alt.0..alt.1].trim().to_owned(),
                });
            }
            Block::Details(details) => {
                collect_block_images(text, &details.body, cache, out, seen);
            }
            _ => {}
        }
    }
}

/// `<details>` 展开状态：按正文内容哈希与块位置的字节偏移记忆。
/// 流式追加会改变哈希，未收完的展开块因此回到自动展开。
#[derive(Default)]
struct FoldState {
    map: RefCell<HashMap<(u64, u32), bool>>,
}

/// 一次正文渲染的上下文：同一份正文共享一个内容哈希，折叠与图片状态都在 `Typeset` 里。
#[derive(Clone, Copy)]
struct State<'a> {
    hash: u64,
    folds: &'a FoldState,
    images: &'a RefCell<ImageCache>,
}

impl State<'_> {
    fn open(&self, at: usize, default: bool) -> bool {
        self.folds.open(self.hash, at as u32, default)
    }

    fn toggle(&self, at: usize, default: bool) {
        self.folds.toggle(self.hash, at as u32, default);
    }
}

impl FoldState {
    fn open(&self, hash: u64, at: u32, default: bool) -> bool {
        self.map.borrow().get(&(hash, at)).copied().unwrap_or(default)
    }

    fn toggle(&self, hash: u64, at: u32, default: bool) {
        let open = self.open(hash, at, default);
        let mut map = self.map.borrow_mut();
        // 手动切换过的块很少；超过上限只丢弃其他正文的记忆，当前正文保持不变。
        if map.len() >= 256 {
            map.retain(|(text, _), _| *text == hash);
        }
        map.insert((hash, at), !open);
    }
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

/// 代码块排版方式：横向滚动、自动换行、文件预览虚拟列表（带最大高度）。
#[derive(Clone, Copy)]
enum CodeMode {
    Horizontal,
    Wrap,
    Preview(f32),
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
    code_block_marked(ui, cache, raw_language, code, wrap, &[], false);
}

/// 与 `code_block_mode_cached` 共用分词缓存，另外在代码行上标出查找命中。
/// `marks` 是 `code` 切片内的有序不重叠字节区间，`reveal` 仅在新跳转时为 true。
pub(super) fn code_block_marked(
    ui: &mut Ui<'_>,
    cache: &mut Typeset,
    raw_language: &str,
    code: &str,
    wrap: bool,
    marks: &[Mark],
    reveal: bool,
) {
    let mode = if wrap { CodeMode::Wrap } else { CodeMode::Horizontal };
    code_block_cached(ui, cache, raw_language, code, mode, marks, reveal);
}

/// 文件预览的代码区：按逻辑行的可变行高虚拟列表，只构建视口内的行，作为预览唯一的纵向滚动。
/// 复用自动换行与行号/语法色绘制，首尾行内各留 10px，内容不足 `max_h` 时按内容高度自适应。
pub(in crate::ai) fn code_preview_list(
    ui: &mut Ui<'_>,
    cache: &mut Typeset,
    raw_language: &str,
    code: &str,
    max_h: f32,
) {
    code_block_cached(ui, cache, raw_language, code, CodeMode::Preview(max_h), &[], false);
}

/// 解析布局并复用 `Typeset` 缓存，再按 `mode` 排版；`Preview` 与 `Wrap` 共用换行分词缓存键。
fn code_block_cached(
    ui: &mut Ui<'_>,
    cache: &mut Typeset,
    raw_language: &str,
    code: &str,
    mode: CodeMode,
    marks: &[Mark],
    reveal: bool,
) {
    let lang = detect_lang(raw_language);
    let wrap = !matches!(mode, CodeMode::Horizontal);
    let key = CacheKey::code(code, lang, wrap, Conditions::of(ui));
    if !cache.entries.contains_key(&key) {
        let layout = parse_code(code, lang);
        let bytes = layout.bytes(code.len());
        if bytes > CACHE_LIMIT {
            render_code_block(ui, code, &layout, mode, marks, reveal);
            return;
        }
        cache.store(key, EntryData::Code(layout), bytes);
    }
    let Some(EntryData::Code(layout)) = cache.lookup(&key) else { return };
    render_code_block(ui, code, layout, mode, marks, reveal);
}

fn render_code_block(
    ui: &mut Ui<'_>,
    code: &str,
    layout: &CodeLayout,
    mode: CodeMode,
    marks: &[Mark],
    reveal: bool,
) {
    let t = ui.theme();
    let palette = Palette::from_theme(&t);
    let line_count = layout.lines.len();
    let digits = line_count.to_string().len().max(2);
    // 行号列是布局宽度，按主题小字档（已含 text_scale）的实际字宽推算。
    let gutter_w = (digits as f32) * (t.font_size_sm * 0.64) + 16.0;
    let line_h = code_line_height(&t);
    let style = (!marks.is_empty()).then(|| InlineStyle::of(&t));
    let wrap = !matches!(mode, CodeMode::Horizontal);
    let mut rest = marks;
    // 两种换行布局共用同一行绘制：命中按行切片推进，无标记时走同一条轻量路径。
    let mut draw_line = |ui: &mut Ui<'_>, line: &CodeLine| {
        // find_ranges 不跨行，按起点逐行切出本行命中。
        let cut = rest.partition_point(|&(start, _, _)| start < line.end);
        let (line_marks, tail) = rest.split_at(cut);
        rest = tail;
        let tokens = &layout.tokens[line.tokens.0 as usize..line.tokens.1 as usize];
        let response = if line.start == line.end {
            ui.text(" ").mono().text_sm().line_height(line_h).response()
        } else {
            let rt = ui.rich_text::<()>(|rt| {
                let mut hits = line_marks;
                for token in tokens {
                    let start = line.start + token.start as usize;
                    let end = line.start + token.end as usize;
                    let mut at = start;
                    while let Some(&(from, to, active)) = hits.first() {
                        if from >= end {
                            break;
                        }
                        let (cut_start, cut_end) = (from.max(start), to.min(end));
                        if cut_start < cut_end {
                            if at < cut_start {
                                code_run(rt, &code[at..cut_start], token.kind, &palette, None);
                            }
                            let bg = style.map(|s| if active { s.mark_active } else { s.mark });
                            code_run(rt, &code[cut_start..cut_end], token.kind, &palette, bg);
                            at = cut_end;
                        }
                        if to <= end {
                            hits = &hits[1..];
                        } else {
                            break;
                        }
                    }
                    if at < end {
                        code_run(rt, &code[at..end], token.kind, &palette, None);
                    }
                }
            })
            .text_sm()
            .line_height(line_h)
            .selectable();
            let rt = if wrap {
                // Grow 会保留最长单词的最小宽度，按容器比例才能让长标识符换行。
                rt.w(cpui::Sizing::Percent(1.0))
            } else {
                rt.truncate()
            };
            rt.response()
        };
        if reveal && line_marks.iter().any(|&(_, _, active)| active) {
            // CPUI 的 reveal 沿祖先逐层滚动，内层横向滚动与消息区纵向滚动一并处理。
            ui.scroll_into_view(&response);
        }
    };

    if wrap {
        // 预览的首尾行各留 10px；行号随首行上留白同步下移，保持与正文对齐。
        let preview = matches!(mode, CodeMode::Preview(_));
        let mut draw_row = |ui: &mut Ui<'_>, i: usize| {
            let line = &layout.lines[i];
            let pad_top = if preview && i == 0 { 10. } else { 0. };
            let pad_bottom = if preview && i + 1 == line_count { 10. } else { 0. };
            ui.row()
                .w_fill()
                .overflow_hidden()
                .pl(gutter_w + 12.)
                .pr(12)
                .pt(pad_top)
                .pb(pad_bottom)
                .children(|ui| {
                    ui.column().absolute().left(8).top(pad_top).w(gutter_w - 16.).children(|ui| {
                        ui.text(i + 1).mono().text_sm().line_height(line_h)
                            .tabular_nums(true).text_align(Align::End).text_color(palette.gutter).w_fill();
                    });
                    draw_line(ui, line);
                });
        };
        match mode {
            CodeMode::Preview(max_h) => {
                // 只构建视口内的行，列表高度随内容自适应并封顶于 `max_h`。
                ui.list(line_count)
                    .estimated_row_height(line_h)
                    .style(cpui::Style::column().w_fill().max_h(max_h))
                    .show(|ui, i| draw_row(ui, i));
            }
            _ => {
                // 行号跟随逻辑行，长标识符按代码区宽度换行，不把后续行号挤到上一行。
                ui.column().w_fill().py(10).gap(0).children(|ui| {
                    for i in 0..line_count {
                        draw_row(ui, i);
                    }
                });
            }
        }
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
                            draw_line(ui, line);
                        }
                    });
                });
        });
}

/// 一个代码 run：保留 token 原有语法色与注释斜体，命中时只叠加底色。
fn code_run(
    rt: &mut RichTextUi<'_, '_, ()>,
    slice: &str,
    kind: TokenKind,
    palette: &Palette,
    mark: Option<Color>,
) {
    let mut run = rt.text(slice).mono();
    if let Some(color) = palette.color(kind) {
        run = run.text_color(color);
        if kind == TokenKind::Comment {
            run = run.italic();
        }
    }
    if let Some(bg) = mark {
        run.bg(bg);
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
    Strike,
    Highlight,
    Code,
    LinkLabel,
    LinkUrl,
    FootnoteRef,
}

#[derive(Debug, Clone, Copy)]
struct Span {
    start: u32,
    end: u32,
    kind: InlineKind,
    /// 链接标签指向的地址区间；其余 span 为 (0, 0)。
    url: (u32, u32),
}

impl Span {
    fn of(start: usize, end: usize, kind: InlineKind) -> Self {
        Self { start: start as u32, end: end as u32, kind, url: (0, 0) }
    }

    fn plain(start: usize, end: usize) -> Self {
        Self::of(start, end, InlineKind::Plain)
    }

    fn link(start: usize, end: usize, url: (usize, usize)) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
            kind: InlineKind::LinkLabel,
            url: (url.0 as u32, url.1 as u32),
        }
    }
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

/// `<details>` 折叠块：摘要与内层块都用原文的绝对字节区间，展开状态由渲染侧按内容记忆。
struct Details {
    /// `<details>` 行的起始偏移，作为折叠状态的稳定键。
    at: usize,
    summary: Option<(usize, usize)>,
    open: bool,
    body: Vec<Block>,
}

enum Block {
    Paragraph { start: usize, end: usize, spans: Vec<Span>, markup: bool },
    Heading { start: usize, end: usize, spans: Vec<Span> },
    Item { marker: MarkerKind, start: usize, end: usize, spans: Vec<Span>, markup: bool },
    Quote { start: usize, end: usize, spans: Vec<Span>, markup: bool },
    Divider,
    Table(Table),
    Details(Box<Details>),
    FootnoteDef { label: (usize, usize), body: (usize, usize) },
    Image { alt: (usize, usize), path: (usize, usize) },
    Math { start: usize, end: usize, formula: math::MathExpr },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Paragraph,
    Heading,
    Item,
    Quote,
    Divider,
    Table,
    Details,
    FootnoteDef,
    Image,
    Math,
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
            Block::Details(_) => BlockKind::Details,
            Block::FootnoteDef { .. } => BlockKind::FootnoteDef,
            Block::Image { .. } => BlockKind::Image,
            Block::Math { .. } => BlockKind::Math,
        }
    }
}

/// 相邻块间距按 winc 的 base 倍数计算，字号与缩放经主题条件进入缓存键。
fn block_gap(prev: BlockKind, next: BlockKind, base: f32) -> f32 {
    match next {
        BlockKind::Heading | BlockKind::Divider => base * 1.5,
        BlockKind::FootnoteDef => base * 0.25,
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
        text_len
            + std::mem::size_of::<Self>()
            + self.blocks.capacity() * std::mem::size_of::<Block>()
            + self.blocks.iter().map(Block::extra_bytes).sum::<usize>()
    }
}

impl Block {
    /// 单个块除结构体本身以外的堆占用，包含嵌套的 `<details>` 正文。
    fn extra_bytes(&self) -> usize {
        match self {
            Block::Paragraph { spans, .. }
            | Block::Heading { spans, .. }
            | Block::Item { spans, .. }
            | Block::Quote { spans, .. } => spans.capacity() * std::mem::size_of::<Span>(),
            Block::Divider | Block::FootnoteDef { .. } | Block::Image { .. } => 0,
            Block::Math { formula, .. } => formula.bytes(),
            Block::Details(details) => {
                std::mem::size_of::<Details>()
                    + details.body.capacity() * std::mem::size_of::<Block>()
                    + details.body.iter().map(Block::extra_bytes).sum::<usize>()
            }
            Block::Table(table) => {
                let mut bytes = table.aligns.capacity() * std::mem::size_of::<CellAlign>();
                bytes += table.rows.capacity() * std::mem::size_of::<Vec<Cell>>();
                for row in &table.rows {
                    bytes += row.capacity() * std::mem::size_of::<Cell>();
                    for cell in row {
                        bytes += cell.spans.capacity() * std::mem::size_of::<Span>();
                    }
                }
                bytes
            }
        }
    }
}

struct BracketIndex {
    closes: Vec<usize>,
    parens: Vec<usize>,
    line_breaks: Vec<usize>,
}

impl BracketIndex {
    fn new(text: &str) -> Self {
        let mut closes = Vec::new();
        let mut parens = Vec::new();
        let mut line_breaks = Vec::new();
        for (at, byte) in text.bytes().enumerate() {
            match byte {
                b']' => closes.push(at),
                b')' => parens.push(at),
                b'\n' => line_breaks.push(at),
                _ => {}
            }
        }
        Self {
            closes,
            parens,
            line_breaks,
        }
    }

    fn close_after(&self, at: usize) -> Option<usize> {
        let index = self.closes.partition_point(|&close| close <= at);
        self.closes.get(index).copied()
    }

    fn paren_after(&self, at: usize) -> Option<usize> {
        let index = self.parens.partition_point(|&paren| paren < at);
        self.parens.get(index).copied()
    }

    fn same_line(&self, start: usize, end: usize) -> bool {
        let index = self
            .line_breaks
            .partition_point(|&line_break| line_break < start);
        !self
            .line_breaks
            .get(index)
            .is_some_and(|&line_break| line_break < end)
    }
}

const INLINE_MARKERS: [char; 6] = ['`', '*', '_', '[', '~', '='];

fn has_markup(text: &str) -> bool {
    // `~` 与 `=` 只有成对才成形，单独的数学符号不应把整段推进富文本路径。
    let brackets = BracketIndex::new(text);
    let mut url_scan = 0;
    text.contains(['`', '*', '_', '['])
        || text.contains("~~")
        || text.contains("==")
        || find_bare_url(text, 0, text.len(), &brackets, &mut url_scan).is_some()
}

/// 裸链接的前一个字符不能属于其它 scheme、路径或邮箱，避免把已带 scheme 的串截成链接。
fn bare_url_boundary(text: &str, at: usize) -> bool {
    text[..at].chars().next_back().map_or(true, |prev| {
        !(prev.is_ascii_alphanumeric() || matches!(prev, '+' | '-' | '.' | ':' | '/' | '@' | '_'))
    })
}

fn scheme_at(bytes: &[u8], at: usize) -> Option<usize> {
    [b"https://".as_slice(), b"http://".as_slice()]
        .into_iter()
        .find_map(|scheme| {
            let end = at + scheme.len();
            bytes
                .get(at..end)
                .is_some_and(|found| found.eq_ignore_ascii_case(scheme))
                .then_some(end)
        })
}

// 测试用：统计网址候选与地址段跳过实际检查的字节数，用于非计时地检测重复扫描。
#[cfg(test)]
thread_local! {
    static URL_BYTE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn take_url_byte_checks() -> usize {
    URL_BYTE_CHECKS.with(|checks| checks.replace(0))
}

/// 网址正文只收 ASCII 可见字符（含路径里的 `*` 与方括号），遇到中文、空白与引号即停；
/// 显式链接的 `[label](` 在扫描时单独止步交给正文解析，尾部标点交给 `trim_url_punctuation`。
fn is_url_byte(b: u8) -> bool {
    #[cfg(test)]
    URL_BYTE_CHECKS.with(|checks| checks.set(checks.get() + 1));
    b.is_ascii_graphic() && !matches!(b, b'<' | b'>' | b'"' | b'`' | b'\\' | b'|')
}

fn trim_url_punctuation(bytes: &[u8], min: usize, mut end: usize) -> usize {
    let mut opens = [0usize; 3];
    let mut closes = [0usize; 3];
    for &b in &bytes[min..end] {
        match b {
            b'(' => opens[0] += 1,
            b')' => closes[0] += 1,
            b'[' => opens[1] += 1,
            b']' => closes[1] += 1,
            b'{' => opens[2] += 1,
            b'}' => closes[2] += 1,
            _ => {}
        }
    }
    while end > min {
        let last = bytes[end - 1];
        if matches!(last, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"') {
            end -= 1;
            continue;
        }
        let idx = match last {
            b')' => 0,
            b']' => 1,
            b'}' => 2,
            _ => break,
        };
        if closes[idx] > opens[idx] {
            closes[idx] -= 1;
            end -= 1;
        } else {
            break;
        }
    }
    end
}

/// authority 尾部只允许会被剥离的外层标点，其余字符（如畸形端口后缀）整条拒绝。
fn is_authority_tail_punctuation(b: u8) -> bool {
    matches!(
        b,
        b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"' | b')' | b']' | b'}'
    )
}

/// `[` 的同行闭合位置，以及它是否构成显式链接 `[label](`。
fn bracket_link(text: &str, brackets: &BracketIndex, open: usize) -> Option<(usize, bool)> {
    let close = brackets.close_after(open)?;
    if !brackets.same_line(open + 1, close) {
        return None;
    }
    let explicit = close > open + 1 && text[close + 1..].starts_with('(');
    Some((close, explicit))
}

/// `http://` 后的 authority：一次扫描完成校验，返回合法时的结束位置（首个 `/`、`?`、`#`、
/// 非 URL 字节或显式链接的 `[` 前）；返回 `Err(位置)` 表示该位置起已不可能构成合法 authority。
/// 拒绝任何 userinfo（含 `%`/`;` 分隔的混淆写法）与畸形端口。
fn scan_authority(
    text: &str,
    brackets: &BracketIndex,
    host_start: usize,
) -> Result<usize, usize> {
    #[derive(Clone, Copy)]
    enum Phase {
        Host,
        Port,
        Tail,
    }
    let bytes = text.as_bytes();
    let mut at = host_start;
    let mut host_alnum = false;
    let mut phase = Phase::Host;
    loop {
        let Some(&b) = bytes.get(at) else {
            return if host_alnum { Ok(at) } else { Err(at) };
        };
        if matches!(b, b'/' | b'?' | b'#') {
            return if host_alnum { Ok(at) } else { Err(at) };
        }
        if b == b'(' {
            // `(` 不参与合法 authority，此候选直接作废；从括号处恢复候选搜索。
            return Err(at);
        }
        if b == b'[' {
            // 显式链接前的 `[` 提前结束正文，authority 只校验它之前的前缀。
            let explicit = host_alnum
                && bracket_link(text, brackets, at).is_some_and(|(_, explicit)| explicit);
            return if explicit { Ok(at) } else { Err(at) };
        }
        if !is_url_byte(b) {
            return if host_alnum { Ok(at) } else { Err(at) };
        }
        let ok = match phase {
            Phase::Host if b.is_ascii_alphanumeric() => {
                host_alnum = true;
                true
            }
            Phase::Host if matches!(b, b'-' | b'.' | b'_') => true,
            Phase::Host
                if host_alnum
                    && b == b':'
                    && bytes.get(at + 1).is_some_and(|next| next.is_ascii_digit()) =>
            {
                phase = Phase::Port;
                true
            }
            Phase::Host if host_alnum && is_authority_tail_punctuation(b) => {
                phase = Phase::Tail;
                true
            }
            Phase::Port if b.is_ascii_digit() => true,
            Phase::Port | Phase::Tail if is_authority_tail_punctuation(b) => {
                phase = Phase::Tail;
                true
            }
            _ => false,
        };
        if !ok {
            return Err(at);
        }
        at += 1;
    }
}

/// 跳过被拒候选所在的地址段，让后续搜索从分隔符后开始，不从候选起点后一字节重扫。
/// 最多走到 `until` 就停，剩余部分由行内标记处理推进，避免长后缀在后续标记处被反复检查。
/// 进入路径（`/`、`?`、`#`）前的 `(` 才交回候选搜索，非 ASCII 尾部里的 `(` 一律停止。
fn url_segment_end(text: &str, from: usize, until: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = from;
    let mut body = true;
    let mut path = false;
    loop {
        if at >= until {
            return until;
        }
        let b = bytes[at];
        if b.is_ascii() {
            if b == b'(' && (!body || !path) {
                return at;
            }
            if !is_url_byte(b) {
                return at;
            }
            if body && matches!(b, b'/' | b'?' | b'#') {
                path = true;
            }
            at += 1;
        } else {
            let Some(ch) = text[at..].chars().next() else { return at };
            if !ch.is_alphanumeric() {
                return at;
            }
            body = false;
            at += ch.len_utf8();
        }
    }
}

/// 在 `text[from..]` 里找最早的裸 `http://`/`https://`；host 必须非空且形如域名或 IP。
/// 每个候选只扫描一次正文；被拒时跳到同一地址段末尾，已检查的字符不会再次进入候选。
fn find_bare_url(
    text: &str,
    from: usize,
    until: usize,
    brackets: &BracketIndex,
    url_scan: &mut usize,
) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut cursor = from.max(*url_scan);
    'candidate: while cursor < until {
        let Some(pos) = text[cursor..until].find(['h', 'H']) else {
            *url_scan = until;
            break;
        };
        let at = cursor + pos;
        cursor = at + 1;
        if !bare_url_boundary(text, at) {
            continue;
        }
        let Some(host_start) = scheme_at(bytes, at) else {
            continue;
        };
        let mut end = match scan_authority(text, brackets, host_start) {
            Ok(end) => end,
            Err(stop) => {
                cursor = url_segment_end(text, stop, until);
                *url_scan = cursor;
                continue 'candidate;
            }
        };
        // authority 已一次校验完毕；进入路径后只处理方括号与正文端点。
        if matches!(bytes.get(end), Some(b'/' | b'?' | b'#')) {
            let mut bracket_from = host_start;
            while end < bytes.len() && is_url_byte(bytes[end]) {
                if bytes[end] == b'[' && end >= bracket_from {
                    // 闭括号位置预先索引，避免每个候选都向后扫描整段正文。
                    match bracket_link(text, brackets, end) {
                        Some((_, true)) => break,
                        Some((close, false)) => bracket_from = close,
                        None => bracket_from = text.len(),
                    }
                }
                end += 1;
            }
        }
        if let Some(next) = text[end..].chars().next()
            && !next.is_ascii()
            && !next.is_whitespace()
            && next.is_alphanumeric()
        {
            // 非 ASCII 字母数字（如中文路径）不支持，整条放弃而不是截成另一个可点地址。
            // `end` 之前都是连续 URL 字节，落在这段里的后续候选同样会撞上同一个非 ASCII 结尾；
            // 记下已扫描末端，避免每个行内标记都把长后缀从头再扫一遍。
            let stop = url_segment_end(text, end, until);
            *url_scan = end.max(stop);
            cursor = stop;
            continue;
        }
        end = trim_url_punctuation(bytes, host_start, end);
        if end > host_start {
            *url_scan = end;
            return Some((at, end));
        }
    }
    None
}

/// 链接只产出可读文本区间，不生成可点击控件。
fn parse_link(
    rest: &str,
    at: usize,
    brackets: &BracketIndex,
) -> Option<((usize, usize), (usize, usize), usize)> {
    rest.strip_prefix('[')?;
    let close = brackets.close_after(at)? - at;
    if !brackets.same_line(at + 1, at + close) {
        return None;
    }
    let label = &rest[1..close];
    if label.is_empty() {
        return None;
    }
    rest.get(close + 1..)?.strip_prefix('(')?;
    let url_start = close + 2;
    let url_end_at = brackets.paren_after(at + url_start)?;
    if !brackets.same_line(at + url_start, url_end_at) {
        return None;
    }
    let url_end = url_end_at - at;
    let url = &rest[url_start..url_end];
    if url.is_empty() {
        return None;
    }
    Some(((1, close), (url_start, url_end), url_end + 1))
}

/// `[^1]` 脚注引用：返回标签区间与标记之后的位置，正文里只留角标。
fn parse_footnote(
    rest: &str,
    at: usize,
    brackets: &BracketIndex,
) -> Option<((usize, usize), usize)> {
    rest.strip_prefix("[^")?;
    let close = brackets.close_after(at + 1)? - at;
    if !brackets.same_line(at + 1, at + close) {
        return None;
    }
    let label = &rest[2..close];
    if label.is_empty() || label.len() > 8 || label.contains(char::is_whitespace) {
        return None;
    }
    Some(((2, close), close + 1))
}

/// 解析一行内的强调、删除线、高亮、行内代码、脚注、链接与裸网址；未闭合或流式半截标记照原样留作普通文本。
fn parse_inline(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let brackets = BracketIndex::new(text);
    let mut start = 0;
    let mut cursor = 0;
    // 网址扫描位置单调前进，格式标记仍由 cursor 独立处理。
    let mut url_scan = 0;
    let mut next_marker = text.find(INLINE_MARKERS);
    loop {
        if next_marker.is_some_and(|marker| marker < cursor) {
            next_marker = text[cursor..].find(INLINE_MARKERS).map(|pos| cursor + pos);
        }
        let marker_at = next_marker;
        let next_url = find_bare_url(
            text,
            cursor,
            marker_at.unwrap_or(text.len()),
            &brackets,
            &mut url_scan,
        );
        if let Some((url_start, url_end)) = next_url {
            let before_marker = marker_at.map_or(true, |marker| url_start < marker);
            if before_marker {
                if start < url_start {
                    spans.push(Span::plain(start, url_start));
                }
                spans.push(Span::link(url_start, url_end, (url_start, url_end)));
                cursor = url_end;
                start = cursor;
                continue;
            }
        }
        let Some(at) = marker_at else { break };
        let rest = &text[at..];
        let marker = &rest[..1];
        // `~~` 与 `==` 只有成对出现才是标记，单个符号仍按正文处理。
        if marker == "~" || marker == "=" {
            let mark = if marker == "~" { "~~" } else { "==" };
            if !rest.starts_with(mark) {
                cursor = at + 1;
                continue;
            }
            let content = at + 2;
            let Some(body) = text[content..].split_once(mark).map(|(body, _)| body) else {
                cursor = content;
                continue;
            };
            if body.is_empty() || body.contains('\n') || body != body.trim() {
                cursor = content;
                continue;
            }
            if start < at {
                spans.push(Span::plain(start, at));
            }
            let kind = if marker == "~" {
                InlineKind::Strike
            } else {
                InlineKind::Highlight
            };
            spans.push(Span::of(content, content + body.len(), kind));
            cursor = content + body.len() + 2;
            start = cursor;
            continue;
        }
        if marker == "[" {
            if let Some(((label_start, label_end), after)) = parse_footnote(rest, at, &brackets) {
                if start < at {
                    spans.push(Span::plain(start, at));
                }
                spans.push(Span::of(
                    at + label_start,
                    at + label_end,
                    InlineKind::FootnoteRef,
                ));
                cursor = at + after;
                start = cursor;
                continue;
            }
            if let Some(((label_start, label_end), (url_start, url_end), after)) =
                parse_link(rest, at, &brackets)
            {
                if start < at {
                    spans.push(Span::plain(start, at));
                }
                let (label_start, label_end) = (at + label_start, at + label_end);
                let (url_start, url_end) = (at + url_start, at + url_end);
                spans.push(Span::link(label_start, label_end, (url_start, url_end)));
                if text[label_start..label_end] != text[url_start..url_end] {
                    spans.push(Span::of(url_start, url_end, InlineKind::LinkUrl));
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
            spans.push(Span::plain(start, at));
        }
        let body_end = cursor + body.len();
        let kind = if marker == "`" {
            InlineKind::Code
        } else if width == 2 {
            InlineKind::Strong
        } else {
            InlineKind::Italic
        };
        spans.push(Span::of(cursor, body_end, kind));
        cursor = text.len() - after.len();
        start = cursor;
    }
    if start < text.len() {
        spans.push(Span::plain(start, text.len()));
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

fn parse_table(text: &str, lines: &[(usize, usize)], i: usize, to: usize) -> Option<(Table, usize)> {
    let (header_start, header_end) = lines[i];
    let header_raw = &text[header_start..line_content_end(text, header_end)];
    if !header_raw.contains('|') {
        return None;
    }
    let (delim_start, delim_end) = *lines.get(i + 1).filter(|_| i + 1 < to)?;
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
    while next < to {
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
    ProseLayout { blocks: parse_blocks(text, &lines, 0, lines.len()) }
}

/// `[^1]: 定义` 行：返回标签与正文相对该行的区间。
fn footnote_def(raw: &str) -> Option<((usize, usize), (usize, usize))> {
    let left = raw.trim_start();
    let offset = raw.len() - left.len();
    let tail = left.strip_prefix("[^")?;
    let close = tail.find(']')? + 2;
    if !left[close..].starts_with("]:") {
        return None;
    }
    let (start, end) = trim_range(left.as_bytes(), close + 2, left.len());
    Some(((offset + 2, offset + close), (offset + start, offset + end)))
}

/// `<details>` 折叠块：`<summary>` 抽成标题，正文按内层 Markdown 递归解析。
/// 流式尚未收到 `</details>` 时先按展开显示已收到的正文。
fn parse_details(text: &str, lines: &[(usize, usize)], i: usize, to: usize) -> Option<(Block, usize)> {
    let (start, end) = *lines.get(i)?;
    let tag = text[start..line_content_end(text, end)].trim();
    if !tag.starts_with("<details") || !tag.ends_with('>') {
        return None;
    }
    let open = tag.trim_end_matches('>').trim_end().ends_with("open");
    let mut close = i + 1;
    while close < to
        && !text[lines[close].0..line_content_end(text, lines[close].1)]
            .trim()
            .starts_with("</details")
    {
        close += 1;
    }
    let closed = close < to;
    // 摘要行单独成标题，整行不进正文。
    let mut summary = None;
    let mut skip = None;
    for line in i + 1..close {
        let (ls, le) = lines[line];
        let raw = &text[ls..line_content_end(text, le)];
        let Some(at) = raw.find("<summary") else { continue };
        let inner = &raw[at + "<summary".len()..];
        let Some(body) = inner.find('>') else { continue };
        let from = at + "<summary".len() + body + 1;
        let to = raw[from..].find("</summary>").map_or(raw.len(), |p| from + p);
        let (s, e) = trim_range(raw.as_bytes(), from, to);
        summary = Some((ls + s, ls + e));
        skip = Some(line);
        break;
    }
    let mut body = Vec::new();
    match skip {
        Some(line) => {
            body.extend(parse_blocks(text, lines, i + 1, line));
            body.extend(parse_blocks(text, lines, line + 1, close));
        }
        None => body.extend(parse_blocks(text, lines, i + 1, close)),
    }
    Some((
        Block::Details(Box::new(Details { at: start, summary, open: open || !closed, body })),
        close + 1,
    ))
}

/// 独占一行的 `![alt](path)` 解析成图片块；行内其余位置的图片语法仍按文本处理。
fn parse_image(raw: &str) -> Option<((usize, usize), (usize, usize))> {
    let left = raw.trim_start();
    let offset = raw.len() - left.len();
    let rest = left.strip_prefix("![")?;
    let close = rest.find(']')? + 2;
    if !left[close..].starts_with("](") {
        return None;
    }
    let tail = &left[close + 1..];
    let end = tail.find(')')?;
    if end == 0 || !tail[end + 1..].trim().is_empty() {
        return None;
    }
    let path = trim_range(tail.as_bytes(), 1, end);
    if path.0 == path.1 {
        return None;
    }
    let path_start = offset + close + 1;
    Some((
        (offset + 2, offset + close),
        (path_start + path.0, path_start + path.1),
    ))
}

/// 独占行的 `$$...$$` 公式块：开闭标记可各占一行，未闭合或非法公式返回 `None` 交回普通文本。
fn parse_math_block(
    text: &str,
    lines: &[(usize, usize)],
    i: usize,
    to: usize,
) -> Option<(Block, usize)> {
    let (line_start, line_end) = *lines.get(i)?;
    let raw = &text[line_start..line_content_end(text, line_end)];
    let trimmed = raw.trim();
    if !trimmed.starts_with("$$") {
        return None;
    }
    let lead = raw.len() - raw.trim_start().len();
    let marker_at = line_start + lead;
    let (start, end, next) = if trimmed.len() >= 4 && trimmed.ends_with("$$") {
        let marker_end = line_start + raw.trim_end().len() - 2;
        let (start, end) = trim_range(text.as_bytes(), marker_at + 2, marker_end);
        (start, end, i + 1)
    } else {
        if trimmed != "$$" {
            return None;
        }
        let mut close = i + 1;
        let mut marker_end = None;
        while close < to {
            let (close_start, close_end) = lines[close];
            let raw = &text[close_start..line_content_end(text, close_end)];
            if raw.trim() == "$$" {
                marker_end = Some(close_start + raw.trim_end().len() - 2);
                break;
            }
            close += 1;
        }
        let marker_end = marker_end?;
        let (start, end) = trim_range(text.as_bytes(), marker_at + 2, marker_end);
        (start, end, close + 1)
    };
    if start >= end {
        return None;
    }
    let formula = math::parse_formula(&text[start..end])?;
    Some((
        Block::Math {
            start,
            end,
            formula,
        },
        next,
    ))
}

/// 把行区间解析成块；`<details>` 正文与表格都限制在该区间内，不越出外层块。
fn parse_blocks(text: &str, lines: &[(usize, usize)], from: usize, to: usize) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut plain: Option<usize> = None;
    let mut i = from;
    while i < to {
        let (start, end) = lines[i];
        let raw = &text[start..line_content_end(text, end)];
        if let Some((math, next)) = parse_math_block(text, lines, i, to) {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            blocks.push(math);
            i = next;
            continue;
        }
        if let Some((table, next)) = parse_table(text, lines, i, to) {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            blocks.push(Block::Table(table));
            i = next;
            continue;
        }
        if let Some((details, next)) = parse_details(text, lines, i, to) {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            blocks.push(details);
            i = next;
            continue;
        }
        // 围栏会把正文切成多段，`</details>` 可能落在后一段开头；单独成行的收尾标记直接跳过。
        if raw.trim().starts_with("</details") {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            i += 1;
            continue;
        }
        if let Some((alt, path)) = parse_image(raw) {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            blocks.push(Block::Image {
                alt: (start + alt.0, start + alt.1),
                path: (start + path.0, start + path.1),
            });
            i += 1;
            continue;
        }
        if let Some((label, body)) = footnote_def(raw) {
            if let Some(plain_start) = plain.take() {
                push_paragraph(text, plain_start, start, &mut blocks);
            }
            blocks.push(Block::FootnoteDef {
                label: (start + label.0, start + label.1),
                body: (start + body.0, start + body.1),
            });
            i += 1;
            continue;
        }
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
    let end_at = lines.get(to).map_or(text.len(), |line| line.0);
    if let Some(plain_start) = plain.take() {
        push_paragraph(text, plain_start, end_at, &mut blocks);
    }
    blocks
}

/// 把围栏外正文按渲染同一份 `parse_prose` 结果序列化为可见纯文本，去掉 Markdown 标记。
pub(super) fn plain(text: &str) -> String {
    let layout = parse_prose(text);
    let mut lines = Vec::new();
    write_plain_blocks(text, &layout.blocks, &mut lines);
    lines.join("\n")
}

/// `Span` 区间相对所属块正文切片；链接地址与脚注角标按渲染时的可见形式输出。
fn plain_inline(text: &str, start: usize, end: usize, spans: &[Span], markup: bool) -> String {
    let source = &text[start..end];
    if !markup {
        return source.to_owned();
    }
    let mut out = String::new();
    for span in spans {
        let body = &source[span.start as usize..span.end as usize];
        match span.kind {
            InlineKind::LinkUrl => {
                out.push_str(" (");
                out.push_str(body);
                out.push(')');
            }
            InlineKind::FootnoteRef => {
                out.push('[');
                out.push_str(body);
                out.push(']');
            }
            _ => out.push_str(body),
        }
    }
    out
}

fn push_plain_blank(lines: &mut Vec<String>) {
    if lines.last().is_some_and(|line| !line.is_empty()) {
        lines.push(String::new());
    }
}

fn plain_blank_between(prev: BlockKind, next: BlockKind) -> bool {
    !matches!(
        (prev, next),
        (BlockKind::Item, BlockKind::Item)
            | (BlockKind::Quote, BlockKind::Quote)
            | (BlockKind::Heading, BlockKind::Paragraph | BlockKind::Item | BlockKind::Quote)
            | (BlockKind::Quote, BlockKind::Item)
    )
}

fn write_plain_blocks(text: &str, blocks: &[Block], lines: &mut Vec<String>) {
    let mut prev: Option<BlockKind> = None;
    for block in blocks {
        let kind = block.kind();
        let mut block_lines: Vec<String> = Vec::new();
        match block {
            Block::Paragraph { start, end, spans, markup } => {
                let body = plain_inline(text, *start, *end, spans, *markup);
                if !body.is_empty() {
                    block_lines.push(body);
                }
            }
            Block::Heading { start, end, spans } => {
                let body = plain_inline(text, *start, *end, spans, true);
                if !body.is_empty() {
                    block_lines.push(body);
                }
            }
            Block::Item { marker, start, end, spans, markup } => {
                let symbol = match marker {
                    MarkerKind::Symbol(symbol) => *symbol,
                    MarkerKind::Source { start, end } => &text[*start..*end],
                };
                let body = plain_inline(text, *start, *end, spans, *markup);
                block_lines.push(if body.is_empty() {
                    symbol.to_owned()
                } else {
                    format!("{symbol} {body}")
                });
            }
            Block::Quote { start, end, spans, markup } => {
                let body = plain_inline(text, *start, *end, spans, *markup);
                if !body.is_empty() {
                    block_lines.push(body);
                }
            }
            Block::Divider => {}
            Block::Table(table) => {
                for row in &table.rows {
                    let cells: Vec<String> = row
                        .iter()
                        .map(|cell| plain_inline(text, cell.start, cell.end, &cell.spans, cell.markup))
                        .filter(|cell| !cell.is_empty())
                        .collect();
                    if !cells.is_empty() {
                        block_lines.push(cells.join("  "));
                    }
                }
            }
            Block::Details(details) => {
                if let Some((start, end)) = details.summary {
                    let summary = text[start..end].trim();
                    if !summary.is_empty() {
                        block_lines.push(summary.to_owned());
                    }
                }
                let mut body = Vec::new();
                write_plain_blocks(text, &details.body, &mut body);
                if !body.is_empty() {
                    if !block_lines.is_empty() {
                        push_plain_blank(&mut block_lines);
                    }
                    block_lines.extend(body);
                }
            }
            Block::FootnoteDef { label, body } => {
                let label = &text[label.0..label.1];
                let body = text[body.0..body.1].trim();
                block_lines.push(if body.is_empty() {
                    format!("[{label}]")
                } else {
                    format!("[{label}] {body}")
                });
            }
            Block::Image { alt, path } => {
                let alt = text[alt.0..alt.1].trim();
                let path = text[path.0..path.1].trim();
                let label = if alt.is_empty() { path } else { alt };
                if !label.is_empty() {
                    block_lines.push(label.to_owned());
                }
            }
            Block::Math { start, end, .. } => {
                let source = &text[*start..*end];
                if !source.is_empty() {
                    block_lines.push(source.to_owned());
                }
            }
        }
        if block_lines.is_empty() {
            continue;
        }
        if !lines.is_empty() && prev.is_some_and(|prev| plain_blank_between(prev, kind)) {
            push_plain_blank(lines);
        }
        lines.extend(block_lines);
        prev = Some(kind);
    }
}

/// 行内样式所需的主题色，一段文字算一次后传给每个 run，不在每个 span 上重取主题。
#[derive(Clone, Copy)]
struct InlineStyle {
    accent: Color,
    highlight: Color,
    /// 查找命中的底色：普通命中用正文色 0.18，当前命中用 0.40，只换底色不改字号与行宽。
    mark: Color,
    mark_active: Color,
}

impl InlineStyle {
    fn of(t: &Theme) -> Self {
        Self {
            accent: t.accent,
            // 高亮底色只用正文色的低透明度（浅色 0.15、深色 0.20），不抢过正文。
            highlight: t.foreground.alpha(if t.is_dark() { 0.20 } else { 0.15 }),
            mark: t.foreground.alpha(0.18),
            mark_active: t.foreground.alpha(0.40),
        }
    }
}

/// 链接只放行 http/https/mailto，其余协议不打开也不执行。
fn link_allowed(url: &str) -> bool {
    match url.split_once(':') {
        Some((scheme, _)) => matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "mailto"),
        None => false,
    }
}

/// 点选正文也会命中链接，所以只有按住 ⌘ 才打开；打开交给系统默认程序，在后台线程执行。
fn open_link(ui: &mut Ui<'_>, url: &str) {
    if !ui.input().command || !link_allowed(url) {
        return;
    }
    let url = url.to_owned();
    std::thread::spawn(move || {
        let _ = std::process::Command::new("open").arg(url).spawn();
    });
}

/// 行内富文本：`links` 收集链接地址区间，键即下标，点击后按协议白名单打开。
fn rich_paragraph(
    ui: &mut Ui<'_>,
    text: &str,
    spans: &[Span],
    heading: bool,
    align: Option<Align>,
    mt: f32,
    marks: &[Mark],
) {
    let style = InlineStyle::of(&ui.theme());
    let line_height = prose_line_height(&ui.theme());
    let mut links = Vec::new();
    let element = ui
        .rich_text(|t| render_runs(t, text, spans, heading, style, &mut links, marks))
        .w_fill()
        .selectable()
        .mt(mt);
    let element = match line_height {
        Some(h) => element.line_height(h),
        None => element,
    };
    let element = match align {
        Some(align) => element.text_align(align),
        None => element,
    };
    let (clicked, _) = element.key_with_response();
    if let Some(&(start, end)) = clicked.and_then(|key| links.get(key)) {
        open_link(ui, &text[start as usize..end as usize]);
    }
}

/// 命中区间从正文坐标换算到某个块的相对坐标：块外丢弃，跨出块的尾端按块末截断。
pub(in crate::ai) fn block_marks(marks: &[Mark], from: usize, to: usize) -> Vec<Mark> {
    marks
        .iter()
        .filter(|(start, _, _)| *start >= from && *start < to)
        .map(|(start, stop, active)| (start - from, (*stop).min(to) - from, *active))
        .collect()
}

/// 把一个 span 按命中区间切段：`None` 表示未命中，`Some(active)` 表示命中且是否当前。
fn hit_pieces(span: &Span, marks: &[Mark]) -> Vec<(usize, usize, Option<bool>)> {
    let (from, to) = (span.start as usize, span.end as usize);
    let mut pieces = Vec::new();
    let mut at = from;
    for (start, end, active) in marks {
        let (start, end) = ((*start).max(from), (*end).min(to));
        if start >= end {
            continue;
        }
        if at < start {
            pieces.push((at, start, None));
        }
        pieces.push((start, end, Some(*active)));
        at = end;
    }
    if at < to {
        pieces.push((at, to, None));
    }
    pieces
}

/// 一段纯文本或行内代码；命中时只加底色。
fn inline_run(
    t: &mut RichTextUi<'_, '_, usize>,
    body: &str,
    code: bool,
    heading: bool,
    mark: Option<Color>,
) {
    let run = if code { t.code(body) } else { t.text(body) };
    let run = if heading { run.font_weight(FontWeight::SEMIBOLD) } else { run };
    if let Some(bg) = mark {
        run.bg(bg);
    }
}

/// 裸链接没有显式标签，标签区间就是地址本身；显式链接的地址另在方括号后。
fn is_bare_url(span: &Span) -> bool {
    span.kind == InlineKind::LinkLabel && span.url == (span.start, span.end)
}

fn render_runs(
    t: &mut RichTextUi<'_, '_, usize>,
    text: &str,
    spans: &[Span],
    heading: bool,
    style: InlineStyle,
    links: &mut Vec<(u32, u32)>,
    marks: &[Mark],
) {
    for span in spans {
        let body = &text[span.start as usize..span.end as usize];
        match span.kind {
            // 查找命中只落在正文纯文本与行内代码，链接、强调与代码围栏不受影响。
            InlineKind::Plain | InlineKind::Code if !marks.is_empty() => {
                let code = span.kind == InlineKind::Code;
                for (start, end, hit) in hit_pieces(span, marks) {
                    let bg = hit.map(|active| if active { style.mark_active } else { style.mark });
                    inline_run(t, &text[start..end], code, heading, bg);
                }
            }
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
            InlineKind::Strike => {
                t.text(body).line_through();
            }
            InlineKind::Highlight => {
                t.text(body).bg(style.highlight);
            }
            InlineKind::Code => {
                let run = t.code(body);
                if heading {
                    run.font_weight(FontWeight::SEMIBOLD);
                }
            }
            InlineKind::LinkLabel => {
                // 标签本身可点（⌘+点击打开），地址紧跟其后以弱化色显示，可直接选中复制。
                let key = links.len();
                links.push(span.url);
                if is_bare_url(span) && !marks.is_empty() {
                    // 裸链接命中时按底色切段，各段复用同一 key，点击任一段都打开整条地址。
                    for (start, end, hit) in hit_pieces(span, marks) {
                        let run = t.link(&text[start..end], key);
                        let run = match hit {
                            Some(active) => run.bg(if active { style.mark_active } else { style.mark }),
                            None => run,
                        };
                        if heading {
                            run.font_weight(FontWeight::SEMIBOLD);
                        }
                    }
                } else {
                    let run = t.link(body, key);
                    if heading {
                        run.font_weight(FontWeight::SEMIBOLD);
                    }
                }
            }
            InlineKind::LinkUrl => {
                t.text(" (").muted();
                t.text(body).muted();
                t.text(")").muted();
            }
            InlineKind::FootnoteRef => {
                t.text(format!("[{body}]")).text_color(style.accent);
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
    prose_marked(ui, cache, text, &[]);
}

/// 查找命中区间：原文的字节范围与是否为当前命中。只影响底色，不改变字号与行宽。
pub(in crate::ai) type Mark = (usize, usize, bool);

/// 与 `prose_cached` 同一份解析缓存，另外在正文纯文本与行内代码上标出查找命中。
pub(in crate::ai) fn prose_marked(ui: &mut Ui<'_>, cache: &mut Typeset, text: &str, marks: &[Mark]) {
    let key = CacheKey::prose(text, Conditions::of(ui));
    if !cache.entries.contains_key(&key) {
        let layout = parse_prose(text);
        let bytes = layout.bytes(text.len());
        if bytes > CACHE_LIMIT {
            render_prose(ui, text, &layout, state_of(&cache, key.hash), marks);
            return;
        }
        cache.store(key, EntryData::Prose(layout), bytes);
    }
    let Some(EntryData::Prose(layout)) = cache.lookup(&key) else { return };
    render_prose(ui, text, layout, state_of(cache, key.hash), marks);
}

/// 缓存与正文内容哈希合成一次渲染的折叠/图片上下文。
fn state_of(cache: &Typeset, hash: u64) -> State<'_> {
    State { hash, folds: &cache.folds, images: &cache.images }
}

fn render_prose(ui: &mut Ui<'_>, text: &str, layout: &ProseLayout, state: State<'_>, marks: &[Mark]) {
    if layout.blocks.is_empty() {
        return;
    }
    // 独立零间距容器承载块间距，避免外层回答栏的 gap 叠加每一块。
    ui.column().w_fill().gap(0).children(|ui| {
        render_blocks(ui, text, &layout.blocks, state, marks);
    });
}

/// 按块绘制一层 Markdown；`<details>` 正文递归复用同一套块渲染。
fn render_blocks(ui: &mut Ui<'_>, text: &str, blocks: &[Block], state: State<'_>, marks: &[Mark]) {
    let base = ui.theme().font_size;
    let mut prev: Option<BlockKind> = None;
    for block in blocks {
        let kind = block.kind();
        let mt = prev.map_or(0.0, |p| block_gap(p, kind, base));
        match block {
            Block::Paragraph { start, end, spans, markup } => {
                let marks = block_marks(marks, *start, *end);
                paragraph(ui, &text[*start..*end], spans, *markup, None, mt, &marks);
            }
            // 标题与正文同字号，仅保留半粗（见 `render_runs`）；非首块上加 1.5×base。
            Block::Heading { start, end, spans } => {
                let title = &text[*start..*end];
                let marks = block_marks(marks, *start, *end);
                // 无行内标记时走文本标签，复用 CPUI 的跨帧测量缓存；有查找命中则改走行内富文本加底色。
                if marks.is_empty() && matches!(spans.as_slice(), [Span { kind: InlineKind::Plain, .. }]) {
                    let line_height = prose_line_height(&ui.theme());
                    let node = ui.text(title)
                        .w_fill()
                        .selectable()
                        .font_weight(FontWeight::SEMIBOLD)
                        .mt(mt);
                    match line_height {
                        Some(h) => { node.line_height(h); }
                        None => { let _ = node; }
                    }
                } else {
                    rich_paragraph(ui, title, spans, true, None, mt, &marks);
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
                    let line_height = prose_line_height(&ui.theme());
                    let mut marker_el = ui
                        .text(marker)
                        .w(marker_w)
                        .text_align(Align::End)
                        .tabular_nums(true)
                        .font_semibold();
                    if marker == "☑" {
                        marker_el = marker_el.text_color(accent);
                    } else {
                        marker_el = marker_el.text_color(muted);
                    }
                    if let Some(h) = line_height {
                        marker_el = marker_el.line_height(h);
                    }
                    drop(marker_el);
                    let marks = block_marks(marks, *start, *end);
                    paragraph(ui, &text[*start..*end], spans, *markup, None, 0.0, &marks);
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
                    let marks = block_marks(marks, *start, *end);
                    paragraph(ui, &text[*start..*end], spans, *markup, None, 0.0, &marks);
                });
            }
            Block::Divider => {
                render_divider(ui, mt, base);
            }
            Block::Table(table) => {
                render_table(ui, text, table, mt, base);
            }
            Block::Details(details) => {
                render_details(ui, text, details, mt, state, marks);
            }
            Block::Image { alt, path } => {
                render_image(ui, text, *alt, *path, mt, state);
            }
            Block::FootnoteDef { label, body } => {
                let t = ui.theme();
                let label = &text[label.0..label.1];
                ui.row().w_fill().items_start().gap(6).mt(mt).children(|ui| {
                    ui.text(format!("[{label}]")).text_sm().text_color(t.accent);
                    ui.text(&text[body.0..body.1]).text_sm().muted().w_fill();
                });
            }
            Block::Math {
                start,
                end,
                formula,
            } => {
                math::render(ui, &text[*start..*end], formula, mt);
            }
        }
        prev = Some(kind);
    }
}

fn render_details(
    ui: &mut Ui<'_>,
    text: &str,
    details: &Details,
    mt: f32,
    state: State<'_>,
    marks: &[Mark],
) {
    let open = state.open(details.at, details.open);
    let summary = details
        .summary
        .map(|(start, end)| text[start..end].trim())
        .filter(|summary| !summary.is_empty())
        .unwrap_or("详情");
    let t = ui.theme();
    let edge = t.border.mix(t.muted_foreground, if t.is_dark() { 0.22 } else { 0.10 });
    let body_bg = t.surface.mix(t.background, 0.3);
    ui.column()
        .w_fill()
        .mt(mt)
        .border(1, edge)
        .rounded(10)
        .bg(body_bg)
        .gap(0)
        .children(|ui| {
            let action = if open { "收起详情" } else { "展开详情" };
            ui.row().w_fill().p(6).children(|ui| {
                if ui
                    .button(summary)
                    .icon(if open { Icon::ChevronDown } else { Icon::ChevronRight })
                    .small()
                    .ghost()
                    .aria_label(format!("{action}：{summary}"))
                    .clicked()
                {
                    state.toggle(details.at, details.open);
                }
            });
            if open {
                ui.column().w_fill().px(12).pb(8).gap(0).children(|ui| {
                    render_blocks(ui, text, &details.body, state, marks);
                });
            }
        });
}

/// 图片按最大宽 420、最大高 320 等比缩放，小图不放大。
fn image_size((width, height): (u32, u32)) -> (f32, f32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (IMAGE_MAX_W / w).min(IMAGE_MAX_H / h).min(1.0);
    ((w * scale).round(), (h * scale).round())
}

fn image_sample(ui: &Ui<'_>) -> u32 {
    (IMAGE_MAX_W * ui.scale_factor()).clamp(IMAGE_MAX_W, IMAGE_SAMPLE_MAX) as u32
}

/// 图片按最大宽 420、最大高 320 等比绘制，下方显示 alt；读不到就给一行明确说明。
fn render_image(
    ui: &mut Ui<'_>,
    text: &str,
    alt: (usize, usize),
    path: (usize, usize),
    mt: f32,
    state: State<'_>,
) {
    let raw = &text[path.0..path.1];
    let alt = text[alt.0..alt.1].trim();
    let sample = image_sample(ui);
    let resolved = state.images.borrow();
    let file = resolved.resolve(raw);
    let known = resolved.base.is_some() || Path::new(raw).is_absolute();
    drop(resolved);
    let Some(file) = file else {
        // 没有会话目录时（例如文件面板的 Markdown 预览）不猜相对路径，保留可读的替代文本。
        let line = if known {
            format!("无法加载图片：{raw}")
        } else {
            format!("{alt} ({raw})")
        };
        ui.text(line).text_sm().muted().w_fill().mt(mt);
        return;
    };
    let waker = ui.waker();
    let bitmap = {
        let mut cache = state.images.borrow_mut();
        match cache.sync(&file, sample, &waker) {
            ImageState::Ready(bitmap) => Some(bitmap.clone()),
            // 先占位，解码完成后由后台线程唤醒重绘。
            ImageState::Loading => return,
            ImageState::Failed => None,
        }
    };
    let Some(bitmap) = bitmap else {
        ui.text(format!("无法加载图片：{raw}")).text_sm().muted().w_fill();
        return;
    };
    let label = if alt.is_empty() { raw } else { alt };
    let (width, height) = image_size(bitmap.size());
    // cpui 把图片 decoration 的点击交给最近交互祖先，用容器响应捕获点击。
    let (_, image) = ui.stack().mt(mt).children_with_response(|ui| {
        ui.image(&bitmap).size(width, height).alt(label);
    });
    if image.hovered() {
        ui.set_cursor(cpui::CursorIcon::Pointer);
    }
    if image.clicked() {
        state.images.borrow_mut().clicked = Some(file.clone());
    }
    // 图片读屏只有 alt，可见说明再补一行，视觉用户也知道这是什么。
    if !alt.is_empty() {
        ui.text(alt).text_sm().muted().w_fill().mt(4.0);
    }
}

fn paragraph(
    ui: &mut Ui<'_>,
    text: &str,
    spans: &[Span],
    markup: bool,
    align: Option<Align>,
    mt: f32,
    marks: &[Mark],
) {
    if text.is_empty() {
        return;
    }
    // 不设 text_size，沿用主题默认正文字号；行高仅由行距偏好覆盖，默认值仍用 CPUI 自带的 1.5 倍行距。
    if markup {
        rich_paragraph(ui, text, spans, false, align, mt, marks);
    } else if !marks.is_empty() {
        rich_paragraph(ui, text, &[Span::plain(0, text.len())], false, align, mt, marks);
    } else {
        let line_height = prose_line_height(&ui.theme());
        let node = ui.text(text).w_fill().selectable().mt(mt);
        let node = match line_height {
            Some(h) => node.line_height(h),
            None => node,
        };
        if let Some(align) = align {
            node.text_align(align);
        } else {
            let _ = node;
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
    let line_height = prose_line_height(&ui.theme());
    if cell.markup {
        rich_paragraph(ui, text, &cell.spans, header, Some(align), 0.0, &[]);
    } else if header {
        let node = ui.text(text)
            .w_fill()
            .selectable()
            .text_align(align)
            .font_weight(FontWeight::SEMIBOLD);
        if let Some(h) = line_height { node.line_height(h); } else { let _ = node; }
    } else {
        let node = ui.text(text).w_fill().selectable().text_align(align);
        if let Some(h) = line_height { node.line_height(h); } else { let _ = node; }
    }
}

struct TableStyle {
    frame: Color,
    header: Color,
    line: Color,
    pad_x: f32,
    pad_y: f32,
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
    let mut widths: Vec<f32> = weights.iter().map(|w| usable * w / total).collect();
    // 5 列以上先保每列 104×阅读缩放；仍然超宽就放进横向滚动容器，不再把列压到不可读。
    let min_col = (104.0 * (base / 14.0)).round();
    let mut scrolled = None;
    if cols >= 5 {
        let wide: Vec<f32> = widths.iter().map(|width| width.max(min_col)).collect();
        let sum: f32 = wide.iter().sum();
        if sum > usable + 0.5 {
            widths = wide;
            scrolled = Some(sum);
        }
    }
    let t = ui.theme();
    let dark = t.is_dark();
    let style = TableStyle {
        frame: t.foreground.alpha(if dark { 0.14 } else { 0.11 }),
        header: t.foreground.alpha(if dark { 0.06 } else { 0.04 }),
        line: t.foreground.alpha(if dark { 0.09 } else { 0.07 }),
        pad_x: (base * 0.8).round(),
        pad_y: (base * 0.5).round(),
    };
    match scrolled {
        Some(width) => {
            ui.scroll()
                .flex_row()
                .w_fill()
                .mt(mt)
                .scrollbar(Scrollbar::Hover)
                .children(|ui| table_grid(ui, text, table, &widths, &style, Some(width), 0.0));
        }
        None => table_grid(ui, text, table, &widths, &style, None, mt),
    }
}

/// 表格本体；`width` 为 `Some` 时按固定总宽排版，交给外层横向滚动。
fn table_grid(
    ui: &mut Ui<'_>,
    text: &str,
    table: &Table,
    widths: &[f32],
    style: &TableStyle,
    width: Option<f32>,
    mt: f32,
) {
    let cols = table.cols.max(1);
    let grid = ui.column().gap(0).border(1, style.frame).rounded(6).mt(mt);
    let grid = match width {
        Some(width) => grid.w(width),
        None => grid.w_fill(),
    };
    grid.children(|ui| {
        for (index, row) in table.rows.iter().enumerate() {
            let mut row_el = ui.row().w_fill().items_start();
            if index == 0 {
                row_el = row_el.bg(style.header).rounded_t(5);
            }
            row_el.children(|ui| {
                for col in 0..cols {
                    let cell_w = widths.get(col).copied().unwrap_or(0.0);
                    let align = match table.aligns.get(col).copied().unwrap_or(CellAlign::Start) {
                        CellAlign::Start => Align::Start,
                        CellAlign::Center => Align::Center,
                        CellAlign::End => Align::End,
                    };
                    ui.column().w(cell_w).px(style.pad_x).py(style.pad_y).children(|ui| {
                        if let Some(cell) = row.get(col) {
                            cell_content(ui, &text[cell.start..cell.end], cell, index == 0, align);
                        }
                    });
                }
            });
            if index + 1 < table.rows.len() {
                ui.column().w_fill().h(1).bg(style.line).children(|_| {});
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
fn code_block_marked_highlights_hits_and_keeps_unmarked_output_unchanged() {
    use cpui::{App, Context, Offscreen, Theme};
    struct MarkCodeApp {
        code: &'static str,
        cache: Typeset,
        marks: Vec<Mark>,
        marked: bool,
        wrap: bool,
    }
    impl App for MarkCodeApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let bg = ui.theme().background;
            ui.column().w(420).h_fill().p(12).bg(bg).children(|ui| {
                if self.marked {
                    code_block_marked(
                        ui,
                        &mut self.cache,
                        "rs",
                        self.code,
                        self.wrap,
                        &self.marks,
                        false,
                    );
                } else {
                    code_block_mode_cached(ui, &mut self.cache, "rs", self.code, self.wrap);
                }
            });
        }
    }
    // CRLF + 中文字符串 + 注释：命中跨 token 与中文，并分别落在普通 token 与注释里。
    let code = "let 标题 = \"中文\";\r\n// 注释 mixed 内容\r\n";
    let title = code.find("标题").unwrap();
    let title_end = code.find("中文").unwrap() + "中文".len();
    let comment = code.find("注释").unwrap();
    let comment_end = code.find(" mixed").unwrap() + " mixed".len();
    let marks = |active: bool| vec![(title, title_end, active), (comment, comment_end, false)];
    let render = |marked: bool, marks: Vec<Mark>, wrap: bool| -> (Vec<u32>, String) {
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(420.0, 300.0, 1.0).unwrap();
        let mut app = MarkCodeApp { code, cache: Typeset::default(), marks, marked, wrap };
        double_frame(&mut ctx, &mut target, &mut app);
        (target.snapshot().pixels.clone(), visible_text(&ctx))
    };
    for wrap in [false, true] {
        let (plain, plain_text) = render(false, Vec::new(), wrap);
        let (unmarked, unmarked_text) = render(true, Vec::new(), wrap);
        assert!(unmarked == plain, "无标记渲染应与既有入口像素一致：wrap={wrap}");
        assert_eq!(unmarked_text, plain_text, "无标记渲染文本不应变化：wrap={wrap}");
        let (normal, normal_text) = render(true, marks(false), wrap);
        let (active, active_text) = render(true, marks(true), wrap);
        assert_eq!(normal_text, plain_text, "普通命中不应改变文字：wrap={wrap}");
        assert_eq!(active_text, plain_text, "当前命中不应改变文字：wrap={wrap}");
        assert!(normal != plain, "普通命中应出现底色：wrap={wrap}");
        assert!(active != normal, "当前命中底色应比普通命中更强：wrap={wrap}");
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
    // 链接注册为可点角色，名字是标签文字，地址紧跟其后作为可复制的正文。
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.role() == Role::Link && node.label() == Some("文档")),
        "链接应成为可点节点"
    );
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
        line_spacing: crate::desktop::DEFAULT_LINE_SPACING.to_bits(),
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

#[test]
fn line_spacing_changes_typeset_key_and_reflows_prose_and_code() {
    use cpui::{App, Context, Offscreen, Theme};
    struct SpaceApp {
        cache: Typeset,
    }
    // 段落要足够长（十余行），比较换行后的总高度才不会被首行字形高度差掩盖。
    const PROSE: &str = "第一段正文需要足够长才能自动换成多行，这样才能观察换行后的行高变化；再补一句让段落继续换行，直到至少占满十余行才比较出差别。重复一遍：第一段正文需要足够长才能自动换成多行，这样才能观察换行后的行高变化；再补一句让段落继续换行，直到至少占满十余行才比较出差别。再重复一遍：第一段正文需要足够长才能自动换成多行，这样才能观察换行后的行高变化；再补一句让段落继续换行，直到至少占满十余行才比较出差别。";
    impl App for SpaceApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).gap(0).children(|ui| {
                prose_cached(ui, &mut self.cache, PROSE);
                code_block_mode_cached(ui, &mut self.cache, "rs", "fn a() {}\nfn b() {}\n", false);
            });
        }
    }
    let default = crate::desktop::DEFAULT_LINE_SPACING;
    crate::desktop::set_line_spacing_for_test(default);
    let mut app = SpaceApp {
        cache: Typeset::default(),
    };
    let mut theme = Theme::light().with_font_size(14.0);
    theme.motion = 0.0;
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(420.0, 800.0, 1.0).unwrap();
    let measure = |ctx: &mut Context, target: &mut Offscreen, app: &mut SpaceApp| -> (f64, f64) {
        ctx.frame(target, app);
        let tree = ctx.accessibility();
        let prose_end = tree
            .nodes
            .iter()
            .find(|(_, n)| n.value() == Some(PROSE))
            .and_then(|(_, n)| n.bounds())
            .expect("缺少正文节点")
            .y1;
        let first = tree
            .nodes
            .iter()
            .find(|(_, n)| n.value() == Some("fn a() {}"))
            .and_then(|(_, n)| n.bounds())
            .expect("缺少首行代码")
            .y0;
        let second = tree
            .nodes
            .iter()
            .find(|(_, n)| n.value() == Some("fn b() {}"))
            .and_then(|(_, n)| n.bounds())
            .expect("缺少次行代码")
            .y0;
        (prose_end, second - first)
    };
    let (default_y, default_code) = measure(&mut ctx, &mut target, &mut app);
    assert_eq!(app.cache.entries.len(), 2, "默认行距下正文与代码各缓存一条");
    crate::desktop::set_line_spacing_for_test(1.8);
    let (wide_y, wide_code) = measure(&mut ctx, &mut target, &mut app);
    assert_eq!(app.cache.entries.len(), 4, "行距进入缓存键，调大后新增两条");
    measure(&mut ctx, &mut target, &mut app);
    assert_eq!(app.cache.entries.len(), 4, "同行距再次渲染应复用缓存");
    crate::desktop::set_line_spacing_for_test(1.2);
    let (tight_y, tight_code) = measure(&mut ctx, &mut target, &mut app);
    assert_eq!(app.cache.entries.len(), 6, "调小行距再新增两条");
    crate::desktop::set_line_spacing_for_test(default);
    assert!(wide_y > default_y, "行距调大后正文应下移：{wide_y} vs {default_y}");
    assert!(tight_y < default_y, "行距调小后正文应上移：{tight_y} vs {default_y}");
    assert!(
        wide_code > default_code && tight_code < default_code,
        "代码行高应随行距变化：tight {tight_code} default {default_code} wide {wide_code}"
    );
}

/// 无障碍树里的全部文字，供正文结构断言。
#[cfg(test)]
fn visible_text(ctx: &cpui::Context) -> String {
    ctx.accessibility()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.value().or_else(|| node.label()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
fn double_frame<A: cpui::App>(ctx: &mut cpui::Context, target: &mut cpui::Offscreen, app: &mut A) {
    ctx.frame(target, app);
    ctx.frame(target, app);
}

/// 按无障碍名点击按钮并重绘两帧。
#[cfg(test)]
fn press_button<A: cpui::App>(
    ctx: &mut cpui::Context,
    target: &mut cpui::Offscreen,
    app: &mut A,
    label: &str,
) {
    let id = ctx
        .accessibility()
        .nodes
        .into_iter()
        .find_map(|(id, node)| {
            (node.role() == cpui::accesskit::Role::Button && node.label() == Some(label)).then_some(id)
        })
        .unwrap_or_else(|| panic!("找不到按钮 {label}\n{}", visible_text(ctx)));
    assert!(
        ctx.accessibility_action(cpui::accesskit::ActionRequest {
            action: cpui::accesskit::Action::Click,
            target_tree: cpui::accesskit::TreeId::ROOT,
            target_node: id,
            data: None,
        }),
        "按钮点击被拒绝：{label}"
    );
    double_frame(ctx, target, app);
}

#[test]
fn find_marks_shift_into_block_coordinates_and_never_leak_across_blocks() {
    // 正文里第二条命中的绝对区间是 6..8；换算后只在从 6 开始的块内可见，块内坐标是 0..2。
    let marks = vec![(6, 8, true)];
    assert!(block_marks(&marks, 0, 6).is_empty(), "第一个段落不该有命中");
    assert_eq!(block_marks(&marks, 6, 20), vec![(0, 2, true)]);
    // 跨出块末的尾端按块末截断，块外部分丢弃。
    assert_eq!(block_marks(&[(6, 30, false)], 6, 10), vec![(0, 4, false)]);
    // 切段：未命中段没有底色，命中段带上当前标记。
    let span = Span::plain(0, 5);
    assert_eq!(
        hit_pieces(&span, &[(1, 3, true)]),
        vec![(0, 1, None), (1, 3, Some(true)), (3, 5, None)]
    );
    assert_eq!(hit_pieces(&span, &[]), vec![(0, 5, None)]);
}

#[test]
fn inline_strike_highlight_and_footnote_spans_keep_plain_symbols() {
    let text = "删~~旧~~留 ==重点== 见[^1]";
    let spans = parse_inline(text);
    let kinds: Vec<(InlineKind, &str)> =
        spans.iter().map(|span| (span.kind, &text[span.start as usize..span.end as usize])).collect();
    assert!(kinds.contains(&(InlineKind::Strike, "旧")));
    assert!(kinds.contains(&(InlineKind::Highlight, "重点")));
    assert!(kinds.contains(&(InlineKind::FootnoteRef, "1")));
    assert_eq!(kinds.iter().filter(|(kind, _)| *kind == InlineKind::Strike).count(), 1);

    // 单个 `~` 与 `=` 以及未成对的标记仍按正文处理，不能吞掉算式。
    for raw in ["a = b", "x ~ y", "a == b && c == d", "1 = 2 ~~未闭合"] {
        let spans = parse_inline(raw);
        assert!(
            spans.iter().all(|span| span.kind == InlineKind::Plain),
            "不应识别出标记：{raw} -> {spans:?}"
        );
    }
}

#[test]
fn footnote_definition_line_becomes_its_own_block() {
    let text = "结论见正文[^1]\n\n[^1]: 这里是定义说明\n";
    let layout = parse_prose(text);
    let def = layout
        .blocks
        .iter()
        .find_map(|block| match block {
            Block::FootnoteDef { label, body } => Some((*label, *body)),
            _ => None,
        })
        .expect("应解析出脚注定义行");
    assert_eq!(&text[def.0.0..def.0.1], "1");
    assert_eq!(&text[def.1.0..def.1.1], "这里是定义说明");
    assert!(
        !layout
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Paragraph { start, end, .. }
                if text[*start..*end].contains("[^1]:"))),
        "定义行不应留在正文段落里"
    );
    struct FootnoteApp {
        text: &'static str,
        cache: Typeset,
    }
    impl cpui::App for FootnoteApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, self.text)
            });
        }
    }
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(420.0, 240.0, 1.0).unwrap();
    let mut app = FootnoteApp { text, cache: Typeset::default() };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let values: String = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.value())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(values.contains("[1]"), "正文应显示脚注角标：{values}");
    assert!(values.contains("这里是定义说明"), "底部应列出定义：{values}");
    assert!(!values.contains("[^1]"), "不应显示原始脚注标记：{values}");
}

#[test]
fn details_block_parses_summary_body_and_toggles_on_click() {
    let text = "<details open>\n<summary>步骤</summary>\n\n- 第一步\n- 第二步\n</details>\n";
    let layout = parse_prose(text);
    let Block::Details(details) = layout.blocks.first().expect("应有折叠块") else {
        panic!("第一个块应是 `<details>`：{:?}", layout.blocks.len());
    };
    let summary = details.summary.expect("应解析出 summary");
    assert_eq!(&text[summary.0..summary.1], "步骤");
    assert!(details.open, "带 open 属性应默认展开");
    assert_eq!(details.body.len(), 2, "正文应是两条列表项");
    assert!(
        !layout.blocks.iter().any(|block| matches!(block, Block::Paragraph { start, end, .. }
            if text[*start..*end].contains("<summary>"))),
        "summary 行不应留在正文"
    );

    struct DetailsApp {
        text: &'static str,
        cache: Typeset,
    }
    impl cpui::App for DetailsApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, self.text)
            });
        }
    }
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(420.0, 300.0, 1.0).unwrap();
    let mut app = DetailsApp { text, cache: Typeset::default() };
    double_frame(&mut ctx, &mut target, &mut app);
    assert!(visible_text(&ctx).contains("第一步"), "默认应展开：{}", visible_text(&ctx));
    press_button(&mut ctx, &mut target, &mut app, "收起详情：步骤");
    assert!(!visible_text(&ctx).contains("第一步"), "点击后应收起：{}", visible_text(&ctx));
    assert!(visible_text(&ctx).contains("步骤"), "收起后仍显示摘要：{}", visible_text(&ctx));
    press_button(&mut ctx, &mut target, &mut app, "展开详情：步骤");
    assert!(visible_text(&ctx).contains("第一步"), "再次点击应展开：{}", visible_text(&ctx));
}

#[test]
fn details_without_summary_streams_open_until_closed() {
    let open = "<details>\n正文一\n";
    let layout = parse_prose(open);
    let Block::Details(details) = layout.blocks.first().unwrap() else {
        panic!("流式未闭合也应成块");
    };
    assert!(details.summary.is_none());
    assert!(details.open, "流式未收到 </details> 时按展开显示");
    assert_eq!(details.body.len(), 1);

    let closed = "<details>\n<summary>标题</summary>\n正文二\n</details>\n";
    let layout = parse_prose(closed);
    let Block::Details(details) = layout.blocks.first().unwrap() else {
        panic!("闭合块应解析出 details");
    };
    assert!(!details.open, "没写 open 的闭合块默认收起");
}

#[test]
fn stray_details_closing_tag_is_skipped_after_a_fence_split() {
    // 消息区按围栏切段渲染，跨段的 `</details>` 收尾行不能作为正文显示出来。
    let text = "后续正文\n</details>\n";
    let layout = parse_prose(text);
    let joined: String = layout
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Paragraph { start, end, .. } => Some(text[*start..*end].to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(joined, "后续正文", "收尾标记不应进入正文");
}

#[test]
fn link_spans_carry_url_and_scheme_whitelist_decides_opening() {
    let text = "参考[文档](https://example.com/a?b=1)说明";
    let spans = parse_inline(text);
    let link = spans
        .iter()
        .find(|span| span.kind == InlineKind::LinkLabel)
        .expect("应解析出链接标签");
    assert_eq!(&text[link.start as usize..link.end as usize], "文档");
    assert_eq!(
        &text[link.url.0 as usize..link.url.1 as usize],
        "https://example.com/a?b=1"
    );
    assert!(link_allowed("http://example.com"));
    assert!(link_allowed("https://example.com"));
    assert!(link_allowed("mailto:me@example.com"));
    assert!(link_allowed("HTTPS://EXAMPLE.COM"), "协议比较不区分大小写");
    for blocked in [
        "javascript:alert(1)",
        "file:///etc/passwd",
        "data:text/html,<b>x</b>",
        "chrome://settings",
        "example.com",
        "",
    ] {
        assert!(!link_allowed(blocked), "不应放行：{blocked}");
    }

    struct LinkApp {
        text: &'static str,
        cache: Typeset,
    }
    impl cpui::App for LinkApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, self.text)
            });
        }
    }
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(420.0, 120.0, 1.0).unwrap();
    let mut app = LinkApp { text, cache: Typeset::default() };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let tree = ctx.accessibility();
    let link = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == cpui::accesskit::Role::Link)
        .expect("链接应是可点节点");
    assert_eq!(link.1.label(), Some("文档"));
    let all: String = tree
        .nodes
        .iter()
        .filter_map(|(_, node)| node.value())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("https://example.com/a?b=1"), "地址应可直接选中复制：{all}");
}

#[test]
fn wide_table_goes_into_horizontal_scroll_and_narrow_stays_inside() {
    let wide = "| 一 | 二 | 三 | 四 | 五 |\n|:--|:--|:--|:--|:--|\n| a | b | c | d | e |\n";
    let narrow = "| 一 | 二 | 三 |\n|:--|:--|:--|\n| a | b | c |\n";
    let parse = |text: &str| {
        let layout = parse_prose(text);
        layout
            .blocks
            .iter()
            .find_map(|block| match block {
                Block::Table(table) => Some(table.cols),
                _ => None,
            })
            .expect("应解析出表格")
    };
    assert_eq!(parse(wide), 5);
    assert_eq!(parse(narrow), 3);

    struct TableApp {
        text: &'static str,
        cache: Typeset,
    }
    impl cpui::App for TableApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, self.text)
            });
        }
    }
    let measure = |text: &'static str, last: &str| -> (f64, f64) {
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(420.0, 300.0, 1.0).unwrap();
        let mut app = TableApp { text, cache: Typeset::default() };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let tree = ctx.accessibility();
        let mut right = 0.0_f64;
        for (_, node) in &tree.nodes {
            if let Some(rect) = node.bounds() {
                right = right.max(rect.x1);
            }
        }
        let cell = |value: &str| {
            tree.nodes
                .iter()
                .find(|(_, node)| node.value() == Some(value))
                .and_then(|(_, node)| node.bounds())
                .unwrap_or_else(|| panic!("缺少单元格 {value}"))
        };
        (right, cell(last).x1)
    };
    let (wide_right, wide_last) = measure(wide, "e");
    // 5 列 × 104 最小列宽超出 420 可用宽度：最后一列落在横向滚动区内，不再被压到不可读。
    assert!(wide_last > 420.0, "宽表末列应超出可视宽度交给横向滚动：{wide_last}");
    assert!(wide_right >= wide_last);
    let (_, narrow_last) = measure(narrow, "c");
    assert!(narrow_last <= 420.0, "3 列窄表仍应压进可用宽度：{narrow_last}");
}

/// 图片按最大宽 420、最大高 320 等比缩放。
#[test]
fn image_size_fits_box_without_upscaling() {
    assert_eq!(image_size((1000, 500)), (420.0, 210.0));
    assert_eq!(image_size((400, 800)), (160.0, 320.0));
    assert_eq!(image_size((100, 50)), (100.0, 50.0));
    assert_eq!(image_size((420, 320)), (420.0, 320.0));
}

#[test]
fn image_cache_rejects_parent_escape_and_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let nested = root.join("shots");
    std::fs::create_dir_all(&nested).unwrap();
    let png = cpui_render::png::encode(8, 4, &[9, 9, 9, 255].repeat(32));
    std::fs::write(nested.join("a.png"), &png).unwrap();
    std::fs::write(root.join("b.png"), &png).unwrap();

    let mut cache = ImageCache::default();
    assert!(cache.resolve("shots/a.png").is_none(), "未写入 cwd 时相对路径不应解析");
    cache.base = Some(root.to_path_buf());
    assert!(cache.resolve("shots/a.png").is_some());
    assert!(cache.resolve("./b.png").is_some());
    assert!(cache.resolve("../b.png").is_none(), "`..` 必须拒绝");
    assert!(cache.resolve("shots/../b.png").is_none(), "夹在中间的 `..` 也要拒绝");
    assert!(cache.resolve("missing.png").is_none());
    assert!(cache.resolve("").is_none());
    // 绝对路径只要求是本机已有文件。
    assert!(cache.resolve(nested.join("a.png").to_str().unwrap()).is_some());
    assert!(cache.resolve("/definitely/not/here.png").is_none());
    // 指向 cwd 之外的符号链接按 cwd 外处理。
    #[cfg(unix)]
    {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("out.png");
        std::fs::write(&target, &png).unwrap();
        std::os::unix::fs::symlink(&target, root.join("link.png")).unwrap();
        assert!(cache.resolve("link.png").is_none(), "符号链接逃出 cwd 应拒绝");
    }
}

#[test]
fn image_block_renders_failure_line_and_existing_file() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("shot.png");
    let png = cpui_render::png::encode(900, 300, &[30, 90, 200, 255].repeat(900 * 300));
    std::fs::write(&file, &png).unwrap();
    let text = format!("![截图]({})\n\n![缺失](/no/such/image.png)\n", file.display());

    struct ImageApp {
        text: String,
        cache: Typeset,
    }
    impl cpui::App for ImageApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, &self.text)
            });
        }
    }
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(440.0, 400.0, 1.0).unwrap();
    let mut app = ImageApp { text, cache: Typeset::default() };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut image = None;
    while std::time::Instant::now() < deadline {
        ctx.frame(&mut target, &mut app);
        image = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, node)| node.role() == cpui::accesskit::Role::Image)
            .and_then(|(_, node)| node.bounds());
        if image.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let rect = image.expect("已有图片应解码并绘制出来");
    let (width, height) = (rect.x1 - rect.x0, rect.y1 - rect.y0);
    assert!((width - 420.0).abs() < 1.0, "图片宽应封顶 420，实测 {width}");
    assert!((height - 140.0).abs() < 1.0, "900×300 等比应为 420×140，实测 {height}");
    let all: String = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.value())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("无法加载图片：/no/such/image.png"), "缺失文件应给出一行说明：{all}");
}

#[test]
fn turn_images_keeps_turn_order_deduplicates_and_rejects_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("note");
    let shots = cwd.join("shots");
    std::fs::create_dir_all(&shots).unwrap();
    let png = cpui_render::png::encode(4, 2, &[40, 80, 120, 255].repeat(8));
    for file in [
        cwd.join("a.png"),
        cwd.join("b.png"),
        cwd.join("fenced.png"),
        shots.join("c.png"),
    ] {
        std::fs::write(file, &png).unwrap();
    }
    let outside = dir.path().join("outside.png");
    std::fs::write(&outside, &png).unwrap();

    let question = "![问题图](a.png)";
    let answer = concat!(
        "![回答图](b.png)\n\n",
        "![重复图](a.png)\n\n",
        "<details>\n<summary>折叠</summary>\n\n![嵌套图](shots/c.png)\n\n</details>\n\n",
        "```md\n![围栏内](fenced.png)\n```\n\n",
        "![越界](../outside.png)\n\n",
        "![缺失](missing.png)\n",
    );

    let mut cache = Typeset::default();
    set_image_base(&mut cache, cwd.to_str().unwrap());
    let images = turn_images(&cache, question, answer);
    let got: Vec<(String, String)> = images
        .into_iter()
        .map(|image| (image.path.file_name().unwrap().to_string_lossy().into_owned(), image.alt))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a.png".to_owned(), "问题图".to_owned()),
            ("b.png".to_owned(), "回答图".to_owned()),
            ("c.png".to_owned(), "嵌套图".to_owned()),
        ],
        "按 question → answer 保序，递归 details，去重并拒绝 ../ 越界、围栏与缺失路径"
    );
}

#[test]
fn math_block_parses_standalone_closed_formulas_and_keeps_source() {
    let single = "$$\\frac{1}{2}$$";
    let layout = parse_prose(single);
    let [
        Block::Math {
            start,
            end,
            formula,
        },
    ] = layout.blocks.as_slice()
    else {
        panic!("单行公式应解析为 Math 块：{}", layout.blocks.len());
    };
    assert_eq!(&single[*start..*end], "\\frac{1}{2}");
    assert!(matches!(formula, math::MathExpr::Frac(..)));

    let multi = "$$\n\\sum_{i=1}^n \\sqrt{x_i^2 + 1}\n$$\n";
    let layout = parse_prose(multi);
    let [
        Block::Math {
            start,
            end,
            formula,
        },
    ] = layout.blocks.as_slice()
    else {
        panic!("多行公式应解析为 Math 块：{}", layout.blocks.len());
    };
    assert_eq!(&multi[*start..*end], "\\sum_{i=1}^n \\sqrt{x_i^2 + 1}");
    assert!(matches!(formula, math::MathExpr::Row(_)));
}

#[test]
fn math_invalid_or_unclosed_falls_back_to_original_text_without_swallowing() {
    let overlong = format!("$${}$$", "a".repeat(2049));
    for text in [
        "$$\\unknown{x}$$",
        "$$x^2^3$$",
        "$$\\frac{1}$$",
        "$${a$$",
        "$$\n\\frac{1}{2}\n",
        "$$\nx^2\n末段文字 $$",
        "$$ note\nfirst paragraph\n\nsecond paragraph $$",
        overlong.as_str(),
    ] {
        let layout = parse_prose(text);
        assert!(
            !layout
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Math { .. })),
            "非法或未闭合公式不应成块：{text:?}"
        );
        let copied = plain(text);
        assert!(
            copied.contains("$$"),
            "回退后应保留原文：{text:?} -> {copied:?}"
        );
        assert!(
            copied.contains(text.trim_matches('$').trim()),
            "回退不得吞字节：{text:?} -> {copied:?}"
        );
    }
}

#[test]
fn plain_keeps_formula_source_without_dollar_fences() {
    assert_eq!(plain("$$\\frac{1}{2}$$"), "\\frac{1}{2}");
    assert_eq!(plain("$$\n\\sum_{i=1}^n x_i\n$$\n"), "\\sum_{i=1}^n x_i");
    assert_eq!(plain("前文\n\n$$a_i^2$$\n"), "前文\n\na_i^2");
}

#[test]
fn math_canvas_exposes_source_formula_as_accessible_name() {
    use cpui::{App, Context, Offscreen, Theme};
    struct MathApp {
        text: String,
        cache: Typeset,
    }
    impl App for MathApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                prose_cached(ui, &mut self.cache, &self.text);
            });
        }
    }
    let source = "\\frac{a+b}{\\sqrt{c}} + \\sum_{i=1}^{n} x_i^2";
    let text = format!("$$\n{source}\n$$\n");
    let mut theme = Theme::light();
    theme.motion = 0.0;
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(420.0, 400.0, 1.0).unwrap();
    let mut app = MathApp {
        text,
        cache: Typeset::default(),
    };
    double_frame(&mut ctx, &mut target, &mut app);
    let tree = ctx.accessibility();
    let node = tree
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(source) || node.value() == Some(source))
        .expect("公式画布应提供源公式无障碍名");
    assert_eq!(node.1.role(), cpui::accesskit::Role::Image);
    assert!(
        !visible_text(&ctx).contains("$$"),
        "不应把 $$ 围栏当正文渲染"
    );
    assert_eq!(app.cache.entries.len(), 1, "公式语法树随正文排版缓存保存");
}

#[test]
fn math_inline_and_fenced_code_never_become_formula_blocks() {
    let inline = "前文 $$x^2$$ 后文\n";
    assert!(
        !parse_prose(inline)
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Math { .. })),
        "行内 $$ 不识别为块公式"
    );
    let wrapped = "前文 $$\nx^2\n$$\n";
    assert!(
        !parse_prose(wrapped)
            .blocks
            .iter()
            .any(|block| matches!(block, Block::Math { .. })),
        "行内 $$ 不跨行成块"
    );
    // 代码围栏由上层 `next_block` 先切走，围栏内公式不进入正文解析。
    let fenced = "正文\n```\n$$\n\\frac{1}{2}\n$$\n```\n尾\n";
    let code = super::next_block(fenced).expect("应切出围栏代码块");
    assert_eq!(code.before, "正文\n");
    assert!(code.code.contains("\\frac{1}{2}"));
    let tail = &fenced[code.consumed..];
    assert_eq!(tail, "尾\n");
    for prose in [code.before, tail] {
        assert!(
            !parse_prose(prose)
                .blocks
                .iter()
                .any(|block| matches!(block, Block::Math { .. })),
            "围栏外应保持正文：{prose:?}"
        );
    }
}

#[cfg(test)]
fn bare_link_spans(text: &str) -> Vec<Span> {
    parse_inline(text)
        .into_iter()
        .filter(|span| span.kind == InlineKind::LinkLabel)
        .collect()
}

#[test]
fn bare_url_parsing_matches_boundary_scheme_and_authority_rules() {
    let linked = [
        (
            "看 https://example.com/a_b?q=1#f。后",
            "https://example.com/a_b?q=1#f",
        ),
        ("看https://example.com/x，后面", "https://example.com/x"),
        ("请见https://example.com/x", "https://example.com/x"),
        (
            "https://example.com/wiki/Rust_(lang)",
            "https://example.com/wiki/Rust_(lang)",
        ),
        ("(https://example.com/a(b)c)", "https://example.com/a(b)c"),
        ("((https://example.com/a)))", "https://example.com/a"),
        ("https://example.com。，；：！？、）", "https://example.com"),
        ("https://example.com.,;:!?)", "https://example.com"),
        (
            "http://example.com:8080/path",
            "http://example.com:8080/path",
        ),
        ("https://example.com:", "https://example.com"),
    ];
    for (raw, want) in linked {
        let spans = parse_inline(raw);
        let links = bare_link_spans(raw);
        assert_eq!(links.len(), 1, "应只识别一个裸链接：{raw}");
        let link = links[0];
        assert_eq!(&raw[link.start as usize..link.end as usize], want, "{raw}");
        assert_eq!(
            link.url,
            (link.start, link.end),
            "裸链接标签区间应与地址相同：{raw}"
        );
        assert!(
            !spans.iter().any(|s| s.kind == InlineKind::LinkUrl),
            "不应追加重复地址：{raw}"
        );
    }
    for raw in [
        "www.example.com/a",
        "me@example.com",
        "mailto:me@example.com",
        "/usr/local/http://example.com",
        "file:///tmp/http://example.com",
        "javascript:https://evil.example",
        "xhttp://example.com",
        "http://",
        "https:///path",
        "http://:8080",
        "https://?q=1",
        "https://example.com/文档",
        "看https://example.com/x后面",
        "https://example.com@evil.example",
        "https://example.com%31@evil.example",
        "https://example.com;@evil.example",
        "https://user@example.com",
        "http://example.com:oops",
        "http://example.com:8080abc",
        "http://example.com:8080_",
    ] {
        let links = bare_link_spans(raw);
        assert!(links.is_empty(), "不应识别为裸链接：{raw} -> {links:?}");
    }

    let explicit = "参考[文档](https://example.com/a?b=1)说明";
    let spans = parse_inline(explicit);
    let links = bare_link_spans(explicit);
    assert_eq!(links.len(), 1, "显式链接不应额外生成裸链接：{spans:?}");
    let label = links[0];
    assert_eq!(&explicit[label.start as usize..label.end as usize], "文档");
    let url = &explicit[label.url.0 as usize..label.url.1 as usize];
    assert_eq!(url, "https://example.com/a?b=1");
    assert_ne!(
        label.url,
        (label.start, label.end),
        "显式链接不能当成裸链接"
    );
    assert!(
        spans.iter().any(|s| s.kind == InlineKind::LinkUrl),
        "地址仍以弱化文本显示"
    );

    let code = "运行 `https://example.com/a_b` 即可";
    assert!(
        bare_link_spans(code).is_empty(),
        "行内代码里的网址不应变成链接"
    );
    assert!(
        parse_inline(code)
            .iter()
            .any(|s| s.kind == InlineKind::Code)
    );
    let fenced = "正文\n```\nhttps://example.com/a\n```\n尾\n";
    let block = super::next_block(fenced).expect("应切出围栏代码块");
    assert!(block.code.contains("https://example.com/a"));
    assert!(bare_link_spans(block.before).is_empty());
    assert!(bare_link_spans(&fenced[block.consumed..]).is_empty());
}

#[test]
fn bare_url_keeps_copy_and_find_highlight_on_rendered_link() {
    let raw = "请访问 https://example.com/a_b?q=1#top。然后";
    assert_eq!(plain(raw), raw, "纯文本复制应保留裸网址原字节");
    assert_eq!(
        plain("参考[文档](https://example.com/a)说明"),
        "参考文档 (https://example.com/a)说明",
        "显式链接的纯文本形式不变"
    );

    struct BareApp {
        text: &'static str,
        marks: Vec<Mark>,
        cache: Typeset,
    }
    impl cpui::App for BareApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let bg = ui.theme().background;
            ui.column().w_fill().h_fill().bg(bg).p(12).children(|ui| {
                prose_marked(ui, &mut self.cache, self.text, &self.marks);
            });
        }
    }
    let render = |text: &'static str, marks: Vec<Mark>| -> (Vec<u32>, Vec<String>) {
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(420.0, 120.0, 1.0).unwrap();
        let mut app = BareApp {
            text,
            marks,
            cache: Typeset::default(),
        };
        double_frame(&mut ctx, &mut target, &mut app);
        let links = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == cpui::accesskit::Role::Link)
            .filter_map(|(_, node)| node.label().map(str::to_owned))
            .collect();
        (target.snapshot().pixels.clone(), links)
    };

    let bare = "见 https://example.com/a_b 完成";
    let (plain_pixels, links) = render(bare, Vec::new());
    assert_eq!(links, ["https://example.com/a_b"]);
    let at = bare.find("https").unwrap();
    let (marked_pixels, marked_links) = render(bare, vec![(at, at + 5, true)]);
    assert_eq!(marked_links.concat(), "https://example.com/a_b", "整条链接");
    assert_ne!(marked_pixels, plain_pixels, "保留查找底色");

    let explicit = "参考[文档](https://example.com)说明";
    let label_at = explicit.find("文档").unwrap();
    let marked = render(explicit, vec![(label_at, label_at + "文档".len(), true)]);
    assert_eq!(marked.0, render(explicit, Vec::new()).0, "旧规则不变");
}

#[test]
fn bare_url_keeps_full_path_before_emphasis_character() {
    let raw = "https://example.com/a*b";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 1, "应识别完整网址：{links:?}");
    assert_eq!(&raw[links[0].start as usize..links[0].end as usize], raw);
}

#[test]
fn bare_url_skips_rejected_segment_without_rescanning() {
    let raw = "https://example.com/文档https://bad.example 后 https://example.com/ok";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 1, "拒绝段内不应重扫出第二个链接：{links:?}");
    assert_eq!(
        &raw[links[0].start as usize..links[0].end as usize],
        "https://example.com/ok"
    );
}

#[test]
fn bare_url_leaves_adjacent_explicit_link_intact() {
    let raw = "https://a/[doc](https://b/)";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 2, "裸链接后应保留显式链接：{links:?}");
    assert_eq!(
        &raw[links[0].start as usize..links[0].end as usize],
        "https://a/"
    );
    assert_eq!(links[0].url, (links[0].start, links[0].end));
    assert_eq!(&raw[links[1].start as usize..links[1].end as usize], "doc");
    let target = &raw[links[1].url.0 as usize..links[1].url.1 as usize];
    assert_eq!(target, "https://b/");
}

#[test]
fn bare_url_keeps_parenthesized_url_after_non_ascii_candidate() {
    let raw = "https://bad.example/中文(https://good.example/)";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 1, "无效候选之后括号内链接应保留：{links:?}");
    assert_eq!(
        &raw[links[0].start as usize..links[0].end as usize],
        "https://good.example/"
    );
}

#[test]
fn inline_link_requires_adjacent_open_paren_after_label() {
    for raw in ["[x]qhttps://a/)", "[x]中)"] {
        let spans = parse_inline(raw);
        assert!(
            spans.iter().all(|span| span.kind != InlineKind::LinkLabel),
            "无效的 ]( 边界不能识别为链接：{raw:?} -> {spans:?}"
        );
    }
}

#[test]
fn bare_url_repeated_unclosed_brackets_keep_all_links() {
    let raw = "https://a/[ ".repeat(512);
    let links = bare_link_spans(&raw);
    assert_eq!(links.len(), 512, "未闭合括号不能吞掉后续网址");
}

#[test]
fn bare_url_after_emphasis_survives_rejected_candidate() {
    let raw = "http://x=**bold**https://good.example/";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 1, "格式标记后的裸网址不能被漏掉：{links:?}");
    assert_eq!(
        &raw[links[0].start as usize..links[0].end as usize],
        "https://good.example/"
    );
}

#[test]
fn bare_url_rejected_segment_does_not_rescan_after_markers() {
    let raw = "http://x=".repeat(512);
    assert!(
        bare_link_spans(&raw).is_empty(),
        "畸形 authority 不能误识别成链接"
    );
}

#[test]
fn bare_url_consecutive_links_keep_order_without_rescanning_markers() {
    let raw = "https://a/ ".repeat(512);
    assert_eq!(bare_link_spans(&raw).len(), 512, "连续网址都应保留为链接");
}

#[test]
fn bare_url_does_not_rescan_past_inline_markers() {
    let raw = "*http://a/*".repeat(512);
    let spans = parse_inline(&raw);
    assert_eq!(
        spans
            .iter()
            .filter(|span| span.kind == InlineKind::Italic)
            .count(),
        512,
        "逐段标记应只消费当前区间，后续网址不应重复预扫"
    );
}

#[test]
fn bare_url_keeps_bracketed_query_value_as_single_link() {
    let raw = "https://example.com/?next=[https://other.example/]";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 1, "查询值不应被截断成第二个链接：{links:?}");
    assert_eq!(&raw[links[0].start as usize..links[0].end as usize], raw);
    assert_eq!(links[0].url, (links[0].start, links[0].end));
}

#[test]
fn bare_url_rejects_invalid_candidate_but_keeps_parenthesized_url() {
    let raw = "http://:oops(https://good.example/)";
    let links = bare_link_spans(raw);
    assert_eq!(links.len(), 1, "应保留括号内的有效链接：{links:?}");
    assert_eq!(
        &raw[links[0].start as usize..links[0].end as usize],
        "https://good.example/"
    );
}

/// 连续畸形候选后紧跟行内标记时，扫描器不应反复重扫后面的长后缀。
#[test]
fn bare_url_malformed_candidates_do_not_rescan_long_suffix() {
    for unit in ["http://@=", "http://@**x**"] {
        let raw = unit.repeat(512);
        let _ = take_url_byte_checks();
        let links = bare_link_spans(&raw);
        let checks = take_url_byte_checks();
        assert!(links.is_empty(), "畸形候选不应识别为链接：{unit}");
        assert!(
            checks <= raw.len() * 8,
            "{unit} 检查 {checks} 字节，超过正文 {} 字节的 8 倍，存在重复扫描",
            raw.len()
        );
    }
}

/// 合法路径整串重复后只在末尾加一个非 ASCII 字符，同样不能触发后缀重复扫描。
#[test]
fn bare_url_non_ascii_tail_on_long_path_does_not_rescan_suffix() {
    for unit in ["https://a.test/=", "https://a.test/*x*", "https://a.test/~"] {
        let mut raw = unit.repeat(1024);
        raw.push('中');
        let _ = take_url_byte_checks();
        let links = bare_link_spans(&raw);
        let checks = take_url_byte_checks();
        assert!(links.is_empty(), "末尾非 ASCII 候选不应识别为链接：{unit}");
        assert!(
            checks <= raw.len() * 8,
            "{unit} 检查 {checks} 字节，超过正文 {} 字节的 8 倍，存在重复扫描",
            raw.len()
        );
    }
}

/// 合法 host 后接非 ASCII 结尾或成串标记时同样不能触发后缀重复扫描。
#[test]
fn bare_url_non_ascii_tail_and_marker_runs_do_not_rescan_long_suffix() {
    for unit in [
        "https://a.test/中*",
        "https://a.test中=",
        "https://a.test/中文**x**",
    ] {
        let raw = unit.repeat(512);
        let _ = take_url_byte_checks();
        let links = bare_link_spans(&raw);
        let checks = take_url_byte_checks();
        assert!(links.is_empty(), "非 ASCII 结尾候选不应识别为链接：{unit}");
        assert!(
            checks <= raw.len() * 8,
            "{unit} 检查 {checks} 字节，超过正文 {} 字节的 8 倍，存在重复扫描",
            raw.len()
        );
    }
}
