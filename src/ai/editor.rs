//! AI 对话输入区的就地 Markdown 编辑器。
//!
//! 草稿字符串始终是唯一真相：非活动行隐藏 Markdown 标记并按行内样式绘制，
//! 光标所在行或被选区覆盖的行显示源码；光标与选区都用源字符串的字节偏移表示。

use cpui::{
    Color, CursorIcon, Font, Frame, Key, Rect, Shortcut, Sizing, TextDirection, Theme, Ui, accesskit::Role,
};
use std::{ops::Range, rc::Rc};

/// 传给 `App::paint` 的标识；当前同一时刻只有一个输入区可见。
pub(super) const TAG: u32 = 0x4149_4544;
const MAX_ROWS: usize = 6;
/// 展开编辑时按窗口高度给输入卡留出的总高度比例与输入区外固定控件高度估算。
const EXPANDED_CARD_RATIO: f32 = 0.66;
const CHROME_HEIGHT: f32 = 108.0;
const FIND_BAR_HEIGHT: f32 = 38.0;
const FIND_REPLACE_HEIGHT: f32 = 36.0;
const ROW_GAP: f32 = 4.0;
const UNDO_LIMIT: usize = 100;
const QUOTE_INDENT: f32 = 15.0;
const QUOTE_BAR: f32 = 3.0;
const CODE_INDENT: f32 = 9.0;

/// 编辑器会处理的编辑键，与 cpui 文本输入框的编辑键集合一致（不含 Escape）。
const EDIT_KEYS: [Key; 17] = [
    Key::Left,
    Key::Right,
    Key::Up,
    Key::Down,
    Key::WordLeft,
    Key::WordRight,
    Key::Home,
    Key::End,
    Key::Backspace,
    Key::Delete,
    Key::SelectAll,
    Key::Copy,
    Key::Cut,
    Key::Undo,
    Key::Redo,
    Key::Enter,
    Key::Tab,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) anchor: usize,
    pub(super) caret: usize,
}

impl Selection {
    fn at(pos: usize) -> Self {
        Self { anchor: pos, caret: pos }
    }

    fn range(&self) -> Range<usize> {
        if self.anchor <= self.caret {
            self.anchor..self.caret
        } else {
            self.caret..self.anchor
        }
    }

    fn collapse(&mut self, at: usize) {
        self.anchor = at;
        self.caret = at;
    }

    fn clamp(&mut self, len: usize) {
        self.anchor = self.anchor.min(len);
        self.caret = self.caret.min(len);
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Flags {
    bold: bool,
    italic: bool,
    code: bool,
    strike: bool,
    link: bool,
    muted: bool,
    code_block: bool,
    preedit: bool,
    converting: bool,
}

#[derive(Clone)]
struct ParsedAtom {
    src: Range<usize>,
    text: String,
    flags: Flags,
    preedit: Option<Range<usize>>,
    replacement: bool,
    width: f32,
}

impl ParsedAtom {
    fn new(src: Range<usize>, text: &str) -> Self {
        Self {
            src,
            text: text.to_string(),
            flags: Flags::default(),
            preedit: None,
            replacement: false,
            width: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Atom {
    src: Range<usize>,
    text: String,
    font: Font,
    color: Color,
    bg: Option<Color>,
    strike: bool,
    preedit: Option<Range<usize>>,
    replacement: bool,
    x: f32,
    width: f32,
    row: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct LineLayout {
    start: usize,
    end: usize,
    row_start: usize,
    row_end: usize,
    atoms: Range<usize>,
    indent: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Layout {
    lines: Vec<LineLayout>,
    atoms: Vec<Atom>,
    rows: usize,
    line_height: f32,
    row_height: f32,
    ascent: f32,
    code_runs: Vec<Range<usize>>,
    quote_rows: Vec<usize>,
    divider_rows: Vec<usize>,
    rendered: String,
}

#[derive(Clone, Copy)]
struct Caret {
    row: usize,
    x: f32,
}

#[derive(Clone, Copy)]
struct SelectRect {
    row: usize,
    x: f32,
    w: f32,
}

struct PaintModel {
    layout: Rc<Layout>,
    scroll_row: usize,
    shown_rows: usize,
    selections: Vec<SelectRect>,
    find_highlights: Vec<SelectRect>,
    find_current: Vec<SelectRect>,
    caret: Option<Caret>,
    placeholder: Option<String>,
    body_font: Font,
    ascent: f32,
    line_height: f32,
    row_height: f32,
    code_bg: Color,
    divider_color: Color,
    selection_color: Color,
    find_match_color: Color,
    find_current_color: Color,
    preedit_color: Color,
    caret_color: Color,
    placeholder_color: Color,
}

#[derive(Default)]
struct FindState {
    open: bool,
    replace_open: bool,
    query: String,
    replacement: String,
    current: usize,
    matches: Vec<Range<usize>>,
    last_query: String,
    last_draft: Option<(u64, usize)>,
    focus_find: bool,
    focus_editor: bool,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
    selection: Selection,
}

// 输入历史浏览状态：记住进入浏览前的草稿与选区，越过最新一条时还原。
struct Recall {
    index: usize,
    draft: String,
    selection: Selection,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditKind {
    Typing,
    Other,
}

#[derive(Clone, Copy, Default)]
struct KeyEdit {
    text: bool,
    selection: bool,
}

const CACHE_ENTRIES: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
struct DocKey {
    hash: u64,
    len: usize,
    body_bits: u32,
    code_bits: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ThemeKey {
    font_size_bits: u32,
    font_size_sm_bits: u32,
    foreground: [u32; 4],
    muted_foreground: [u32; 4],
    accent: [u32; 4],
    dark: bool,
}

impl ThemeKey {
    fn new(theme: &Theme) -> Self {
        Self {
            font_size_bits: theme.font_size.to_bits(),
            font_size_sm_bits: theme.font_size_sm.to_bits(),
            foreground: color_bits(theme.foreground),
            muted_foreground: color_bits(theme.muted_foreground),
            accent: color_bits(theme.accent),
            dark: theme.is_dark(),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct LayoutKey {
    doc: DocKey,
    active: Vec<usize>,
    width_bits: u32,
    theme: ThemeKey,
}

#[derive(Default)]
struct LayoutCache {
    docs: Vec<(DocKey, Rc<ParsedDoc>)>,
    layouts: Vec<(LayoutKey, Rc<Layout>)>,
}

impl LayoutCache {
    fn layout(
        &mut self,
        draft: &str,
        selection: Selection,
        composing: Option<(&str, Option<Range<usize>>)>,
        width: f32,
        theme: &Theme,
        fonts: &cpui::FontSystem,
    ) -> Rc<Layout> {
        let body_size = theme.font_size;
        let code_size = theme.font_size_sm;
        let doc_key = DocKey {
            hash: content_hash(draft),
            len: draft.len(),
            body_bits: body_size.to_bits(),
            code_bits: code_size.to_bits(),
        };
        let doc = match cache_get(&mut self.docs, &doc_key) {
            Some(doc) => doc,
            None => {
                let doc = Rc::new(build_parsed_doc(draft, fonts, body_size, code_size));
                cache_put(&mut self.docs, doc_key, doc.clone());
                doc
            }
        };
        if let Some(composing) = composing {
            return Rc::new(build_layout_from_doc(
                draft, &doc, selection, Some(composing), width, theme, fonts,
            ));
        }
        let active = doc
            .lines
            .iter()
            .enumerate()
            .filter_map(|(index, line)| line_is_active(&line.spec, selection).then_some(index))
            .collect();
        let key = LayoutKey {
            doc: doc_key,
            active,
            width_bits: width.to_bits(),
            theme: ThemeKey::new(theme),
        };
        if let Some(hit) = cache_get(&mut self.layouts, &key) {
            return hit;
        }
        let layout = Rc::new(build_layout_from_doc(
            draft, &doc, selection, None, width, theme, fonts,
        ));
        cache_put(&mut self.layouts, key, layout.clone());
        layout
    }
}

fn content_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn color_bits(color: Color) -> [u32; 4] {
    [color.r.to_bits(), color.g.to_bits(), color.b.to_bits(), color.a.to_bits()]
}

fn cache_get<K: PartialEq, V: Clone>(entries: &mut Vec<(K, V)>, key: &K) -> Option<V> {
    let index = entries.iter().position(|(entry, _)| entry == key)?;
    let entry = entries.remove(index);
    let value = entry.1.clone();
    entries.push(entry);
    Some(value)
}

fn cache_put<K: PartialEq, V>(entries: &mut Vec<(K, V)>, key: K, value: V) {
    if let Some(index) = entries.iter().position(|(entry, _)| entry == &key) {
        entries.remove(index);
    }
    entries.push((key, value));
    if entries.len() > CACHE_ENTRIES {
        entries.remove(0);
    }
}

/// 输入区跨帧状态；每个会话由 `identity` 隔离撤销记录和选区。
#[derive(Default)]
pub(super) struct Editor {
    selection: Selection,
    identity: Option<(usize, Option<usize>, bool)>,
    seen: String,
    preferred_x: Option<f32>,
    dragging: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// 连续文本输入的上次落点；落点一致时合并为一步撤销。
    typing_end: Option<usize>,
    recall: Option<Recall>,
    scroll_row: usize,
    focused: bool,
    preedit_seen: (String, Option<Range<usize>>),
    find: FindState,
    expanded: bool,
    scroll_to_selection: bool,
    paint: Option<PaintModel>,
    cache: LayoutCache,
}

pub(super) struct EditorResult {
    pub(super) response: cpui::Response,
    pub(super) changed: bool,
    pub(super) pasted: bool,
}

impl Editor {
    pub(super) fn paint(&self, frame: &mut Frame<'_>, rect: Rect) {
        if let Some(paint) = &self.paint {
            paint_model(paint, frame, rect);
        }
    }

    #[cfg(test)]
    pub(super) fn scroll_row(&self) -> usize {
        self.scroll_row
    }

    #[cfg(test)]
    pub(super) fn focused(&self) -> bool {
        self.focused
    }

    pub(super) fn selection(&self) -> Selection {
        self.selection
    }

    /// 把光标放到 `at`（按草稿长度收紧），用于恢复会话落库的光标位置。
    pub(super) fn set_caret(&mut self, at: usize) {
        self.selection = Selection::at(at.min(self.seen.len()));
        self.scroll_to_selection = true;
    }

    /// 在光标处插入外部文本（不替换已有选区），并入撤销记录，返回插入起点。
    pub(super) fn insert_snippet(&mut self, draft: &mut String, text: &str) -> usize {
        let at = self.selection.caret;
        self.selection = Selection::at(at);
        if self.insert(draft, text, EditKind::Other) {
            // 立刻对齐 seen，否则下一帧 sync 会把这次插入当成外部改写并清掉撤销记录。
            self.seen.clear();
            self.seen.push_str(draft);
        }
        at
    }

    pub(super) fn expanded(&self) -> bool {
        self.expanded
    }

    pub(super) fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
    }

    pub(super) fn find_open(&self) -> bool {
        self.find.open
    }

    pub(super) fn find_replace_open(&self) -> bool {
        self.find.replace_open
    }

    pub(super) fn find_query(&self) -> &str {
        &self.find.query
    }

    pub(super) fn find_query_mut(&mut self) -> &mut String {
        &mut self.find.query
    }

    pub(super) fn replace_query_mut(&mut self) -> &mut String {
        &mut self.find.replacement
    }

    pub(super) fn open_find(&mut self, replace: bool) {
        self.find.open = true;
        if replace {
            self.find.replace_open = true;
        }
        self.find.focus_find = true;
    }

    pub(super) fn close_find(&mut self) {
        self.find.open = false;
        self.find.focus_find = false;
        self.find.focus_editor = true;
    }

    pub(super) fn toggle_replace(&mut self) {
        self.find.replace_open = !self.find.replace_open;
    }

    pub(super) fn take_find_focus(&mut self) -> bool {
        std::mem::take(&mut self.find.focus_find)
    }

    pub(super) fn take_editor_focus(&mut self) -> bool {
        std::mem::take(&mut self.find.focus_editor)
    }

    /// 草稿或查找词变化时重算命中；返回查找词是否变化。
    fn refresh_find(&mut self, draft: &str) -> bool {
        let key = (content_hash(draft), draft.len());
        let query_changed = self.find.last_query != self.find.query;
        if !query_changed && self.find.last_draft == Some(key) {
            return false;
        }
        self.find.matches = find_matches(draft, &self.find.query);
        self.find.last_query.clone_from(&self.find.query);
        self.find.last_draft = Some(key);
        if query_changed || self.find.matches.is_empty() {
            self.find.current = 0;
        } else {
            self.find.current = self.find.current.min(self.find.matches.len() - 1);
        }
        query_changed
    }

    fn select_current_match(&mut self, scroll: bool) {
        let Some(range) = self.find.matches.get(self.find.current).cloned() else {
            return;
        };
        self.selection = Selection { anchor: range.start, caret: range.end };
        self.preferred_x = None;
        self.typing_end = None;
        self.scroll_to_selection |= scroll;
    }

    /// 查找词输入后调用：立即更新命中计数，并把选区移到第一个命中。
    pub(super) fn find_query_edited(&mut self, draft: &str) {
        let query_changed = self.refresh_find(draft);
        if query_changed && !self.find.matches.is_empty() {
            self.select_current_match(true);
        }
    }

    pub(super) fn find_summary(&mut self, draft: &str) -> (usize, usize, bool) {
        self.refresh_find(draft);
        let total = self.find.matches.len();
        let current = if total == 0 { 0 } else { self.find.current.min(total - 1) + 1 };
        let no_results = !self.find.query.is_empty() && total == 0;
        (current, total, no_results)
    }

    pub(super) fn find_step(&mut self, draft: &str, forward: bool) {
        self.refresh_find(draft);
        if self.find.matches.is_empty() {
            return;
        }
        let len = self.find.matches.len();
        self.find.current = if forward { (self.find.current + 1) % len } else { (self.find.current + len - 1) % len };
        self.select_current_match(true);
    }

    /// 历史操作后重新计算命中，选区使用历史快照，不重新选中当前命中。
    fn refresh_find_after_history(&mut self, draft: &str) {
        self.find.matches = find_matches(draft, &self.find.query);
        self.find.last_query.clone_from(&self.find.query);
        self.find.last_draft = Some((content_hash(draft), draft.len()));
        self.find.current = if self.find.matches.is_empty() {
            0
        } else {
            self.find.current.min(self.find.matches.len() - 1)
        };
        self.seen.clear();
        self.seen.push_str(draft);
    }

    pub(super) fn find_undo(&mut self, draft: &mut String) -> bool {
        if !self.undo(draft) {
            return false;
        }
        self.refresh_find_after_history(draft);
        self.scroll_to_selection = true;
        true
    }

    pub(super) fn find_redo(&mut self, draft: &mut String) -> bool {
        if !self.redo(draft) {
            return false;
        }
        self.refresh_find_after_history(draft);
        self.scroll_to_selection = true;
        true
    }

    pub(super) fn replace_current(&mut self, draft: &mut String) -> bool {
        self.refresh_find(draft);
        if self.find.query.is_empty() || self.find.matches.is_empty() {
            return false;
        }
        let current = self.find.current.min(self.find.matches.len() - 1);
        let range = self.find.matches[current].clone();
        self.selection = Selection { anchor: range.start, caret: range.end };
        self.push_undo(draft);
        let replacement = self.find.replacement.clone();
        let replaced_end = range.start + replacement.len();
        draft.replace_range(range, &replacement);
        self.find.matches = find_matches(draft, &self.find.query);
        self.find.last_query.clone_from(&self.find.query);
        self.find.last_draft = Some((content_hash(draft), draft.len()));
        self.typing_end = None;
        self.preferred_x = None;
        if self.find.matches.is_empty() {
            self.find.current = 0;
            self.selection.collapse(replaced_end.min(draft.len()));
        } else {
            self.find.current = self
                .find
                .matches
                .iter()
                .position(|m| m.start >= replaced_end)
                .unwrap_or(0);
            self.select_current_match(true);
        }
        self.seen.clear();
        self.seen.push_str(draft);
        true
    }

    pub(super) fn replace_all(&mut self, draft: &mut String) -> bool {
        self.refresh_find(draft);
        if self.find.query.is_empty() || self.find.matches.is_empty() {
            return false;
        }
        let matches = self.find.matches.clone();
        self.push_undo(draft);
        let replacement = self.find.replacement.clone();
        let mut out = String::with_capacity(draft.len());
        let mut last = 0usize;
        for range in &matches {
            out.push_str(&draft[last..range.start]);
            out.push_str(&replacement);
            last = range.end.min(draft.len());
        }
        out.push_str(&draft[last..]);
        *draft = out;
        self.find.matches = find_matches(draft, &self.find.query);
        self.find.last_query.clone_from(&self.find.query);
        self.find.last_draft = Some((content_hash(draft), draft.len()));
        self.find.current = 0;
        self.typing_end = None;
        self.preferred_x = None;
        if self.find.matches.is_empty() {
            self.selection.clamp(draft.len());
        } else {
            self.select_current_match(true);
        }
        self.seen.clear();
        self.seen.push_str(draft);
        true
    }

    fn reset(&mut self, draft: &str, identity: (usize, Option<usize>, bool)) {
        self.identity = Some(identity);
        self.clear_history(draft);
    }

    fn clear_history(&mut self, draft: &str) {
        self.selection = Selection::at(draft.len());
        self.seen.clear();
        self.seen.push_str(draft);
        self.preferred_x = None;
        self.dragging = false;
        self.undo.clear();
        self.redo.clear();
        self.typing_end = None;
        self.recall = None;
        self.scroll_row = 0;
        self.focused = false;
        self.preedit_seen = (String::new(), None);
        self.find = FindState::default();
        self.expanded = false;
        self.scroll_to_selection = false;
    }

    /// 输入区外的代码改写了草稿（清空、撤回排队消息、切换草稿）时对齐到末尾。
    fn sync_external(&mut self, draft: &str) {
        self.clear_history(draft);
    }

    fn layout(
        &mut self,
        ui: &Ui<'_>,
        draft: &str,
        selection: Selection,
        composing: Option<(&str, Option<Range<usize>>)>,
        width: f32,
    ) -> Rc<Layout> {
        let theme = ui.theme();
        self.cache.layout(draft, selection, composing, width, &theme, ui.font_system())
    }

    fn max_rows(&self, row_height: f32, window_height: f32) -> usize {
        if !self.expanded {
            return MAX_ROWS;
        }
        let row_height = row_height.max(1.0);
        let mut chrome = CHROME_HEIGHT;
        if self.find.open {
            chrome += FIND_BAR_HEIGHT;
            if self.find.replace_open {
                chrome += FIND_REPLACE_HEIGHT;
            }
        }
        let target = (window_height * EXPANDED_CARD_RATIO - chrome).max(row_height * MAX_ROWS as f32);
        ((target / row_height).floor() as usize).max(MAX_ROWS)
    }

    /// 会话切换或草稿被外部改写时重置编辑器状态；查找条渲染前也要先同步。
    pub(super) fn sync(&mut self, draft: &str, identity: (usize, Option<usize>, bool)) {
        if self.identity != Some(identity) {
            self.reset(draft, identity);
        } else if self.seen.as_str() != draft {
            self.sync_external(draft);
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui<'_>,
        draft: &mut String,
        placeholder: &str,
        identity: (usize, Option<usize>, bool),
        mut history: impl FnMut() -> Vec<String>,
    ) -> EditorResult {
        self.sync(draft, identity);
        let theme = ui.theme();
        let width = ui.available_width().max(1.0);
        let (initial_preedit, initial_cursor) = {
            let input = ui.input();
            let cursor = input.preedit_cursor.map(|(start, end)| start..end);
            (input.preedit.clone(), cursor)
        };
        let initial_composing =
            (self.focused && !initial_preedit.is_empty()).then_some((initial_preedit.as_str(), initial_cursor));
        let mut layout = self.layout(ui, draft, self.selection, initial_composing, width);
        let max_rows = self.max_rows(layout.row_height, ui.window_size().1);
        let shown_before = layout.rows.clamp(1, max_rows);
        let provisional_height = layout.row_height * shown_before as f32;
        let empty = draft.is_empty();
        let mut element = ui
            .custom_area(TAG, Sizing::FILL, provisional_height)
            .ime()
            .keys(&EDIT_KEYS)
            .track_pointer()
            .aria_role(Role::MultilineTextInput)
            .aria_label("输入问题");
        let rendered = rendered_text(&layout);
        if !rendered.is_empty() {
            element = element.aria_value(rendered);
        }
        if empty {
            element = element.aria_description(placeholder);
        }
        let response = element.response();
        let rect = response.rect();
        let focused = response.focused();
        if response.hovered() || self.dragging {
            ui.set_cursor(CursorIcon::Text);
        }
        let (typed, pasted, preedit, preedit_cursor) = match ui.ime_on(&response) {
            Some(ime) => (
                ime.text().to_owned(),
                ime.pasted(),
                ime.preedit().to_owned(),
                ime.preedit_cursor(),
            ),
            None => (String::new(), false, String::new(), None),
        };
        let mut changed = false;
        if focused {
            let (pointer, press, down, release) = {
                let input = ui.input();
                (input.pointer, input.pressed, input.down || input.pressed, input.released)
            };
            let mut moved = false;
            if let Some((px, py)) = pointer {
                let inside = rect.contains(px, py);
                let lx = (px - rect.x).max(0.0);
                let ly = py - rect.y + self.scroll_row as f32 * layout.row_height;
                let row = row_at(ly, layout.row_height, layout.rows);
                if press && inside {
                    let off = offset_at_in(ui, &layout, row, lx, draft);
                    self.selection.collapse(off);
                    self.dragging = true;
                    moved = true;
                    if response.double_clicked() {
                        let (start, end) = word_bounds(draft, off);
                        self.selection = Selection { anchor: start, caret: end };
                        self.dragging = false;
                    }
                }
                if self.dragging && down {
                    let off = offset_at_in(ui, &layout, row, lx, draft);
                    if off != self.selection.caret {
                        self.selection.caret = off;
                        moved = true;
                    }
                    if release {
                        self.dragging = false;
                    }
                } else if !down {
                    self.dragging = false;
                }
            } else if !down || release {
                self.dragging = false;
            }
            if moved {
                self.preferred_x = None;
                self.typing_end = None;
                layout = self.layout(ui, draft, self.selection, None, width);
            }
            if !typed.is_empty() {
                let edited = if pasted {
                    self.paste(draft, &typed)
                } else {
                    self.insert(draft, &typed, EditKind::Typing)
                };
                if edited {
                    changed = true;
                }
            }
            if preedit.is_empty() {
                let (keys, shift, shift_enter) = {
                    let input = ui.input();
                    let shift_enter = input.shift
                        || input.shortcuts.iter().any(|s| *s == Shortcut::new(Key::Enter).shift());
                    let keys: Vec<Key> = input
                        .keys
                        .iter()
                        .copied()
                        .filter(|key| EDIT_KEYS.contains(key))
                        .collect();
                    (keys, input.shift, shift_enter)
                };
                for key in keys {
                    let edit = self.apply_key(ui, draft, key, shift, shift_enter, &layout, &mut history);
                    if key == Key::Tab {
                        // Tab 在 cpui 里同时是焦点前进键：编辑区已消费它，就从本帧输入里取走，
                        // 否则 after_layout 的同帧焦点移动会把光标挪出输入区。
                        ui.take_key(Key::Tab);
                    }
                    if edit.text {
                        changed = true;
                    }
                    if edit.text || edit.selection {
                        layout = self.layout(ui, draft, self.selection, None, width);
                    }
                }
            }
        } else {
            self.dragging = false;
        }
        let composing = (focused && !preedit.is_empty()).then_some((preedit.as_str(), preedit_cursor.clone()));
        layout = self.layout(ui, draft, self.selection, composing, width);
        if self.find.open {
            self.refresh_find(draft);
        }
        let max_rows = self.max_rows(layout.row_height, ui.window_size().1);
        let shown = layout.rows.clamp(1, max_rows);
        let max_scroll = layout.rows.saturating_sub(shown);
        let caret_point = if focused {
            let point = if !preedit.is_empty() {
                preedit_point_in(ui, &layout, &preedit, preedit_cursor.clone())
                    .unwrap_or_else(|| point_in(ui, &layout, self.selection.caret))
            } else {
                point_in(ui, &layout, self.selection.caret)
            };
            Some(point)
        } else if self.find.open || self.scroll_to_selection {
            Some(point_in(ui, &layout, self.selection.caret))
        } else {
            None
        };
        if layout.rows <= shown {
            self.scroll_row = 0;
        } else {
            let row = caret_point.map_or(self.scroll_row, |(row, _)| row);
            if row < self.scroll_row {
                self.scroll_row = row;
            } else if row >= self.scroll_row + shown {
                self.scroll_row = row + 1 - shown;
            }
            self.scroll_row = self.scroll_row.min(max_scroll);
        }
        self.scroll_to_selection = false;
        let height_final = layout.row_height * shown as f32;
        let selection_rects = if preedit.is_empty() {
            selection_rects(&layout, self.selection, ui.font_system())
        } else {
            Vec::new()
        };
        let (find_highlights, find_current) = if self.find.open && !self.find.matches.is_empty() && preedit.is_empty() {
            let mut rest = Vec::new();
            let mut current = Vec::new();
            for (index, range) in self.find.matches.iter().enumerate() {
                if index == self.find.current {
                    current = range_rects(&layout, range.clone(), ui.font_system());
                } else {
                    rest.extend(range_rects(&layout, range.clone(), ui.font_system()));
                }
            }
            (rest, current)
        } else {
            (Vec::new(), Vec::new())
        };
        let caret = if focused { caret_point.map(|(row, x)| Caret { row, x }) } else { None };
        let row_height = layout.row_height;
        let line_height = layout.line_height;
        let ascent = layout.ascent;
        let placeholder_model = (draft.is_empty() && preedit.is_empty()).then(|| placeholder.to_owned());
        let body_font = Font::ui(theme.font_size);
        self.paint = Some(PaintModel {
            layout,
            scroll_row: self.scroll_row,
            shown_rows: shown,
            selections: selection_rects,
            find_highlights,
            find_current,
            caret,
            placeholder: placeholder_model,
            body_font,
            ascent,
            line_height,
            row_height,
            code_bg: code_background(&theme),
            divider_color: theme.border_strong,
            selection_color: theme.selection,
            find_match_color: theme.accent.alpha(if theme.is_dark() { 0.24 } else { 0.18 }),
            find_current_color: theme.accent.alpha(if theme.is_dark() { 0.52 } else { 0.42 }),
            preedit_color: theme.accent,
            caret_color: theme.foreground,
            placeholder_color: theme.muted_foreground,
        });
        if focused && let Some((row, x)) = caret_point {
            let y = (row as isize - self.scroll_row as isize).max(0) as f32 * row_height
                + (row_height - line_height) / 2.0;
            ui.set_ime_caret(&response, Rect::new(x, y, 1.5, line_height));
        }
        let focus_changed = self.focused != focused;
        let preedit_changed = self.preedit_seen != (preedit.clone(), preedit_cursor.clone());
        self.focused = focused;
        self.preedit_seen = (preedit, preedit_cursor);
        self.seen.clear();
        self.seen.push_str(draft);
        if changed || focus_changed || preedit_changed || (height_final - provisional_height).abs() > 0.5 {
            ui.request_repaint();
        }
        EditorResult { response, changed, pasted }
    }

    fn apply_key(
        &mut self,
        ui: &mut Ui<'_>,
        draft: &mut String,
        key: Key,
        shift: bool,
        shift_enter: bool,
        layout: &Layout,
        history: &mut dyn FnMut() -> Vec<String>,
    ) -> KeyEdit {
        let range = self.selection.range();
        let mut edit = KeyEdit::default();
        let move_to = |selection: &mut Selection, target: usize| {
            if shift {
                selection.caret = target;
            } else {
                *selection = Selection::at(target);
            }
        };
        match key {
            Key::Left => {
                if !shift && !range.is_empty() {
                    self.selection.collapse(range.start);
                } else {
                    let from = if shift { self.selection.caret } else { range.start };
                    move_to(&mut self.selection, prev_boundary(draft, from));
                }
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
            }
            Key::Right => {
                if !shift && !range.is_empty() {
                    self.selection.collapse(range.end);
                } else {
                    let from = if shift { self.selection.caret } else { range.end };
                    move_to(&mut self.selection, next_boundary(draft, from));
                }
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
            }
            Key::WordLeft => {
                if !shift && !range.is_empty() {
                    self.selection.collapse(range.start);
                } else {
                    let from = if shift { self.selection.caret } else { range.start };
                    move_to(&mut self.selection, prev_word(draft, from));
                }
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
            }
            Key::WordRight => {
                if !shift && !range.is_empty() {
                    self.selection.collapse(range.end);
                } else {
                    let from = if shift { self.selection.caret } else { range.end };
                    move_to(&mut self.selection, next_word(draft, from));
                }
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
            }
            Key::Home | Key::End => {
                let (row, _) = point_in(ui, layout, self.selection.caret);
                let (start, end) = layout.row_bounds(row);
                let target = if key == Key::Home { start } else { end };
                move_to(&mut self.selection, target);
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
            }
            Key::Up | Key::Down => {
                let (row, current_x) = point_in(ui, layout, self.selection.caret);
                // 光标在草稿开头按 ↑ 回溯已发送问题；浏览中在末行按 ↓ 前进或还原原草稿，其余情况照常移动光标。
                let recall = if range.is_empty() && key == Key::Up {
                    self.selection.caret == 0
                } else {
                    range.is_empty() && self.recall.is_some() && row + 1 >= layout.rows
                };
                if recall {
                    let entries = history();
                    if self.recall_step(&entries, key == Key::Up, draft) {
                        edit.text = true;
                        edit.selection = true;
                        return edit;
                    }
                }
                let x = self.preferred_x.unwrap_or(current_x);
                let target_row = if key == Key::Down {
                    if row + 1 >= layout.rows { row } else { row + 1 }
                } else {
                    row.saturating_sub(1)
                };
                let target = offset_at_in(ui, layout, target_row, x, draft);
                move_to(&mut self.selection, target);
                self.preferred_x = Some(x);
                self.typing_end = None;
                edit.selection = true;
            }
            Key::Backspace => {
                if self.delete_backward(draft) {
                    self.preferred_x = None;
                    edit.text = true;
                }
            }
            Key::Delete => {
                if self.delete_forward(draft) {
                    self.preferred_x = None;
                    edit.text = true;
                }
            }
            Key::SelectAll => {
                self.selection = Selection { anchor: 0, caret: draft.len() };
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
            }
            Key::Copy => {
                let range = self.selection.range();
                if !range.is_empty() {
                    ui.copy_text(draft[range].to_owned());
                }
            }
            Key::Cut => {
                let range = self.selection.range();
                if !range.is_empty() {
                    ui.copy_text(draft[range.clone()].to_owned());
                    self.push_undo(draft);
                    draft.replace_range(range.clone(), "");
                    self.selection.collapse(range.start);
                    self.preferred_x = None;
                    self.typing_end = None;
                    edit.text = true;
                }
            }
            Key::Undo => {
                if self.undo(draft) {
                    self.preferred_x = None;
                    edit.text = true;
                }
            }
            Key::Redo => {
                if self.redo(draft) {
                    self.preferred_x = None;
                    edit.text = true;
                }
            }
            Key::Enter => {
                // 普通 Enter 由输入区外层当作发送/排队取走，落到这里的换行键按 Markdown 上下文续写。
                if shift_enter {
                    let (range, text) = newline_edit(draft, &range);
                    if self.splice(draft, range, &text, true) {
                        edit.text = true;
                    }
                }
            }
            Key::Tab => {
                edit = self.tab(draft, shift, &range, ui);
            }
            _ => {}
        }
        edit
    }

    fn push_undo(&mut self, draft: &str) {
        self.undo.push(Snapshot { text: draft.to_owned(), selection: self.selection });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.typing_end = None;
        self.recall = None;
    }

    // 浏览历史：↑ 更旧，↓ 更新；越过最新一条时还原进入前的草稿与光标。
    fn recall_step(&mut self, entries: &[String], older: bool, draft: &mut String) -> bool {
        if older {
            match &mut self.recall {
                None => {
                    if entries.is_empty() {
                        return false;
                    }
                    self.recall = Some(Recall {
                        index: entries.len() - 1,
                        draft: draft.clone(),
                        selection: self.selection,
                    });
                }
                Some(state) => {
                    if state.index == 0 {
                        return false;
                    }
                    state.index -= 1;
                }
            }
        } else {
            let Some(state) = &mut self.recall else {
                return false;
            };
            if state.index + 1 < entries.len() {
                state.index += 1;
            } else {
                let state = self.recall.take().unwrap();
                *draft = state.draft;
                self.selection = state.selection;
                self.selection.clamp(draft.len());
                self.preferred_x = None;
                self.typing_end = None;
                self.undo.clear();
                self.redo.clear();
                return true;
            }
        }
        let index = self.recall.as_ref().unwrap().index;
        *draft = entries[index].clone();
        self.selection = Selection::at(0);
        self.preferred_x = None;
        self.typing_end = None;
        self.undo.clear();
        self.redo.clear();
        true
    }

    fn insert(&mut self, draft: &mut String, text: &str, kind: EditKind) -> bool {
        if text.is_empty() {
            return false;
        }
        let range = self.selection.range();
        if kind == EditKind::Typing {
            if let Some(pair) = single_pair(text) {
                return self.insert_pair(draft, pair, &range);
            }
            if range.is_empty()
                && is_pair_closer(text)
                && draft[range.start..].starts_with(text)
            {
                // 闭合键与后一个字符配对时只移过光标，不重复插入。
                let caret = range.start + text.len();
                self.selection = Selection::at(caret);
                self.preferred_x = None;
                self.typing_end = Some(caret);
                return true;
            }
        }
        let join = kind == EditKind::Typing && range.is_empty() && self.typing_end == Some(range.start);
        if !join {
            self.push_undo(draft);
        }
        draft.replace_range(range.clone(), text);
        let caret = range.start + text.len();
        self.selection = Selection::at(caret);
        self.preferred_x = None;
        self.typing_end = (kind == EditKind::Typing).then_some(caret);
        true
    }

    // 空选区时补全一对并停在中间；有选区时把选中文本包进配对符号。
    fn insert_pair(&mut self, draft: &mut String, (open, close): (char, char), range: &Range<usize>) -> bool {
        if !range.is_empty() {
            let selected = draft[range.clone()].to_owned();
            self.push_undo(draft);
            let mut replacement = String::with_capacity(open.len_utf8() + selected.len() + close.len_utf8());
            replacement.push(open);
            replacement.push_str(&selected);
            replacement.push(close);
            draft.replace_range(range.clone(), &replacement);
            let start = range.start + open.len_utf8();
            let end = start + selected.len();
            self.selection = Selection { anchor: start, caret: end };
            self.preferred_x = None;
            self.typing_end = None;
            return true;
        }
        let caret = range.start;
        if open == close && draft[caret..].starts_with(close) {
            // 同字符配对（引号、$）紧邻同字符时只移过光标，避免重复插入。
            let after = caret + close.len_utf8();
            self.selection = Selection::at(after);
            self.preferred_x = None;
            self.typing_end = Some(after);
            return true;
        }
        let join = self.typing_end == Some(caret);
        if !join {
            self.push_undo(draft);
        }
        let mut pair = String::with_capacity(open.len_utf8() + close.len_utf8());
        pair.push(open);
        pair.push(close);
        draft.replace_range(caret..caret, &pair);
        let inside = caret + open.len_utf8();
        self.selection = Selection::at(inside);
        self.preferred_x = None;
        self.typing_end = Some(inside);
        true
    }

    // 用一段文本替换 `range`；`typing` 为真且起点与上次连续输入相接时并入同一步撤销，
    // 换行与缩进也走这里，所以它们和前后打字同属一组撤销。
    fn splice(&mut self, draft: &mut String, range: Range<usize>, text: &str, typing: bool) -> bool {
        let join = typing && range.is_empty() && self.typing_end == Some(range.start);
        if !join {
            self.push_undo(draft);
        }
        draft.replace_range(range.clone(), text);
        let caret = range.start + text.len();
        self.selection = Selection::at(caret);
        self.preferred_x = None;
        self.typing_end = typing.then_some(caret);
        true
    }

    // 粘贴：多行文本按光标所在行的列表/引用/围栏前缀对齐，单步撤销，不做自动配对。
    fn paste(&mut self, draft: &mut String, text: &str) -> bool {
        let range = self.selection.range();
        let aligned = indent_pasted(draft, range.start, text);
        self.splice(draft, range, &aligned, false)
    }

    // Tab：表格行内跳单元格，其余情况插入 4 空格缩进；Shift+Tab 回退一格或取消缩进。
    fn tab(&mut self, draft: &mut String, shift: bool, range: &Range<usize>, ui: &Ui<'_>) -> KeyEdit {
        let mut edit = KeyEdit::default();
        match table_cell_step(draft, range, shift, ui) {
            CellStep::Move(selection) => {
                self.selection = selection;
                self.preferred_x = None;
                self.typing_end = None;
                edit.selection = true;
                return edit;
            }
            CellStep::Stay => return edit,
            CellStep::Outside => {}
        }
        if !range.is_empty() {
            edit.text = self.indent_lines(draft, range, !shift);
            edit.selection = edit.text;
        } else if shift {
            edit.text = self.dedent_line(draft);
        } else {
            edit.text = self.splice(draft, range.start..range.start, INDENT, true);
        }
        edit
    }

    // 选区跨行时整行缩进（Tab）或取消缩进（Shift+Tab），缩进后仍选中这段文本。
    fn indent_lines(&mut self, draft: &mut String, range: &Range<usize>, indent: bool) -> bool {
        let block_start = line_bounds_at(draft, range.start).0;
        let block_end = line_bounds_at(draft, range.end.saturating_sub(1).max(range.start)).1;
        let block = &draft[block_start..block_end];
        let mut text = String::with_capacity(block.len() + INDENT.len());
        for (index, line) in block.split('\n').enumerate() {
            if index > 0 {
                text.push('\n');
            }
            if indent {
                text.push_str(INDENT);
                text.push_str(line);
            } else {
                text.push_str(&line[dedent_len(line)..]);
            }
        }
        if text == block {
            return false;
        }
        let len = text.len();
        if !self.splice(draft, block_start..block_end, &text, true) {
            return false;
        }
        self.selection = Selection { anchor: block_start, caret: block_start + len };
        true
    }

    // 光标所在行取消一级缩进，光标保持在原文字符前。
    fn dedent_line(&mut self, draft: &mut String) -> bool {
        let caret = self.selection.caret;
        let start = line_bounds_at(draft, caret).0;
        let len = dedent_len(&draft[start..]);
        if len == 0 || !self.splice(draft, start..start + len, "", true) {
            return false;
        }
        self.selection = Selection::at(caret.saturating_sub(len).max(start));
        true
    }

    fn delete_backward(&mut self, draft: &mut String) -> bool {
        let range = self.selection.range();
        if !range.is_empty() {
            self.push_undo(draft);
            draft.replace_range(range.clone(), "");
            self.selection.collapse(range.start);
            return true;
        }
        if self.selection.caret == 0 {
            return false;
        }
        let prev = prev_boundary(draft, self.selection.caret);
        self.push_undo(draft);
        draft.replace_range(prev..self.selection.caret, "");
        self.selection.collapse(prev);
        true
    }

    fn delete_forward(&mut self, draft: &mut String) -> bool {
        let range = self.selection.range();
        if !range.is_empty() {
            self.push_undo(draft);
            draft.replace_range(range.clone(), "");
            self.selection.collapse(range.start);
            return true;
        }
        if self.selection.caret >= draft.len() {
            return false;
        }
        let next = next_boundary(draft, self.selection.caret);
        self.push_undo(draft);
        draft.replace_range(self.selection.caret..next, "");
        true
    }

    fn undo(&mut self, draft: &mut String) -> bool {
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.recall = None;
        self.redo.push(Snapshot { text: draft.clone(), selection: self.selection });
        if self.redo.len() > UNDO_LIMIT {
            self.redo.remove(0);
        }
        *draft = snapshot.text;
        self.selection = snapshot.selection;
        self.selection.clamp(draft.len());
        self.typing_end = None;
        true
    }

    fn redo(&mut self, draft: &mut String) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.recall = None;
        self.undo.push(Snapshot { text: draft.clone(), selection: self.selection });
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        *draft = snapshot.text;
        self.selection = snapshot.selection;
        self.selection.clamp(draft.len());
        self.typing_end = None;
        true
    }
}

const AUTO_PAIRS: [(char, char); 11] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('$', '$'),
    ('「', '」'),
    ('『', '』'),
    ('（', '）'),
    ('【', '】'),
    ('《', '》'),
];

fn single_char(text: &str) -> Option<char> {
    let mut chars = text.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some(ch)
}

fn single_pair(text: &str) -> Option<(char, char)> {
    let ch = single_char(text)?;
    AUTO_PAIRS.iter().copied().find(|(open, _)| *open == ch)
}

fn is_pair_closer(text: &str) -> bool {
    let Some(ch) = single_char(text) else {
        return false;
    };
    AUTO_PAIRS.iter().any(|(_, close)| *close == ch)
}

/// 一级缩进宽度；Tab 输入与整行缩进都用它。
const INDENT: &str = "    ";

/// 一行在草稿中的范围（不含换行符）。
fn line_bounds_at(draft: &str, at: usize) -> (usize, usize) {
    let at = at.min(draft.len());
    let start = draft[..at].rfind('\n').map_or(0, |index| index + 1);
    let end = draft[at..].find('\n').map_or(draft.len(), |index| at + index);
    (start, end)
}

fn leading_ws(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// 取消一级缩进时要从行首删掉的字节数：一个 Tab，或最多四个空格。
fn dedent_len(line: &str) -> usize {
    if line.starts_with('\t') {
        return 1;
    }
    leading_ws(line).min(INDENT.len())
}

/// 列表项续写标记：有序列表序号加一，任务项回到未勾选；`advance` 为假时沿用原标记。
fn list_marker_text(
    draft: &str,
    start: usize,
    end: usize,
    ordered: bool,
    task: Option<bool>,
    advance: bool,
) -> String {
    let raw = &draft[start..end];
    let bullet = raw.chars().next().unwrap_or('-');
    if task.is_some() {
        return format!("{bullet} [ ] ");
    }
    if !ordered {
        return format!("{bullet} ");
    }
    let digits: String = raw.chars().take_while(char::is_ascii_digit).collect();
    let delimiter = raw[digits.len()..].chars().next().unwrap_or('.');
    let number = digits.parse::<u64>().unwrap_or(1);
    let number = if advance { number + 1 } else { number };
    format!("{number}{delimiter} ")
}

/// 回车换行要替换的范围与新文本：列表/引用续写标记并保持缩进，空项删掉标记退出，
/// 围栏内继承行首缩进，空行则补上闭合围栏。
fn newline_edit(draft: &str, range: &Range<usize>) -> (Range<usize>, String) {
    if !range.is_empty() {
        return (range.clone(), "\n".to_owned());
    }
    let at = range.start;
    let specs = classify_lines(draft);
    let Some(index) = specs.iter().position(|spec| at >= spec.start && at <= spec.end) else {
        return (at..at, "\n".to_owned());
    };
    let spec = specs[index];
    let line = &draft[spec.start..spec.end];
    let ws = leading_ws(line);
    match spec.kind {
        LineKind::Code => {
            if line.trim().is_empty()
                && let Some(fence) = specs[..index]
                    .iter()
                    .rev()
                    .find(|spec| matches!(spec.kind, LineKind::CodeFenceOpen { .. }))
            {
                let fence_line = &draft[fence.start..fence.end];
                let marker: String = fence_line
                    .trim_start()
                    .chars()
                    .take_while(|&ch| ch == '`' || ch == '~')
                    .collect();
                let indent = &fence_line[..leading_ws(fence_line)];
                return (spec.start..spec.end, format!("{indent}{marker}\n"));
            }
            let indent = &line[..ws];
            (at..at, format!("\n{indent}"))
        }
        LineKind::Quote { content } => {
            if draft[content..spec.end].trim().is_empty() {
                return (spec.start..content, String::new());
            }
            let mut marker = draft[spec.start + ws..content].to_owned();
            if !marker.ends_with(' ') {
                marker.push(' ');
            }
            (at..at, format!("\n{}{marker}", &line[..ws]))
        }
        LineKind::List { marker_end, ordered, task } => {
            let marker_start = spec.start + ws;
            if draft[marker_end..spec.end].trim().is_empty() {
                return (spec.start..marker_end, String::new());
            }
            let marker = list_marker_text(draft, marker_start, marker_end, ordered, task, true);
            (at..at, format!("\n{}{marker}", &line[..ws]))
        }
        _ => (at..at, "\n".to_owned()),
    }
}

/// 粘贴时新行要对齐的前缀：围栏内取行首缩进，引用与列表取续写标记，其余不加前缀。
fn paste_prefix(draft: &str, at: usize) -> String {
    let specs = classify_lines(draft);
    let Some(spec) = specs.iter().find(|spec| at >= spec.start && at <= spec.end) else {
        return String::new();
    };
    let line = &draft[spec.start..spec.end];
    let ws = leading_ws(line);
    match spec.kind {
        LineKind::Code | LineKind::CodeFenceOpen { .. } => line[..ws].to_owned(),
        LineKind::Quote { content } => {
            let mut marker = draft[spec.start + ws..content].to_owned();
            if !marker.ends_with(' ') {
                marker.push(' ');
            }
            format!("{}{marker}", &line[..ws])
        }
        LineKind::List { marker_end, ordered, task } => {
            let start = spec.start + ws;
            let marker = list_marker_text(draft, start, marker_end, ordered, task, false);
            format!("{}{marker}", &line[..ws])
        }
        _ => String::new(),
    }
}

/// 多行粘贴按光标行前缀对齐，保留各行自身的相对缩进；单行粘贴原样插入。
fn indent_pasted(draft: &str, at: usize, text: &str) -> String {
    if !text.contains('\n') {
        return text.to_owned();
    }
    let prefix = paste_prefix(draft, at);
    let mut out = String::with_capacity(text.len() + prefix.len() * 4);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(&prefix);
            }
        }
        out.push_str(line);
    }
    out
}

fn table_row_cells(draft: &str, spec: &LineSpec) -> Vec<Range<usize>> {
    let Some((body_start, body_end)) = table_line_body(draft, spec) else {
        return Vec::new();
    };
    parse_table_cells(draft, body_start, body_end)
}

/// 表格行内的 Tab 跳格结果。
enum CellStep {
    /// 光标不在表格行内。
    Outside,
    /// 在表格行内但无可跳单元格（表头首列回退、末行末列）。
    Stay,
    Move(Selection),
}

/// 表格行内的 Tab 跳格目标。
fn table_cell_step(
    draft: &str,
    range: &Range<usize>,
    back: bool,
    ui: &Ui<'_>,
) -> CellStep {
    let theme = ui.theme();
    let specs = classify_lines(draft);
    let Some(line) = specs.iter().position(|spec| range.start >= spec.start && range.start <= spec.end)
    else {
        return CellStep::Outside;
    };
    let tables = find_tables(draft, &specs, ui.font_system(), theme.font_size, theme.font_size_sm);
    let Some(table) = tables.iter().find(|table| table.lines.contains(&line)) else {
        return CellStep::Outside;
    };
    let rows: Vec<usize> = table
        .lines
        .clone()
        .filter(|&index| index != table.separator)
        .collect();
    // 光标停在分隔行时按表头处理，Tab 进入首行数据。
    let wanted = if line == table.separator { table.separator + 1 } else { line };
    let Some(current) = rows.iter().position(|&index| index == wanted) else {
        return CellStep::Stay;
    };
    let cells = table_row_cells(draft, &specs[rows[current]]);
    let column = cells
        .iter()
        .position(|cell| range.start <= cell.end)
        .unwrap_or(cells.len().saturating_sub(1));
    let (row, column) = if back {
        match column.checked_sub(1) {
            Some(column) => (current, column),
            None => match current.checked_sub(1) {
                Some(row) => (row, usize::MAX),
                None => return CellStep::Stay,
            },
        }
    } else if column + 1 < cells.len() {
        (current, column + 1)
    } else {
        // shortcut: 末行末列的 Tab 不再新建一行，需要继续填表时手工补行。
        (current + 1, 0)
    };
    let Some(cells) = rows.get(row).map(|&index| table_row_cells(draft, &specs[index])) else {
        return CellStep::Stay;
    };
    let Some(cell) = cells.get(column.min(cells.len().saturating_sub(1))) else {
        return CellStep::Stay;
    };
    CellStep::Move(Selection { anchor: cell.start, caret: cell.end })
}

fn point_in(ui: &Ui<'_>, layout: &Layout, pos: usize) -> (usize, f32) {
    layout.point(pos, ui.font_system())
}

fn preedit_point_in(
    ui: &Ui<'_>,
    layout: &Layout,
    preedit: &str,
    cursor: Option<Range<usize>>,
) -> Option<(usize, f32)> {
    layout.preedit_point(preedit, cursor, ui.font_system())
}

fn offset_at_in(ui: &Ui<'_>, layout: &Layout, row: usize, x: f32, draft: &str) -> usize {
    layout.offset_at(row, x, draft, ui.font_system())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Normal,
    Heading { content: usize },
    Quote { content: usize },
    List { marker_end: usize, ordered: bool, task: Option<bool> },
    Divider,
    CodeFenceOpen { content: usize },
    CodeFenceClose,
    Code,
}

#[derive(Clone, Copy)]
struct LineSpec {
    start: usize,
    end: usize,
    kind: LineKind,
}

struct ParsedLine {
    spec: LineSpec,
    atoms: Vec<ParsedAtom>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableAlign {
    Left,
    Center,
    Right,
}

struct TableCell {
    atoms: Vec<ParsedAtom>,
    width: f32,
}

struct TableRow {
    cells: Vec<TableCell>,
}

struct TableBlock {
    lines: Range<usize>,
    separator: usize,
    align: Vec<TableAlign>,
    rows: Vec<TableRow>,
    column_widths: Vec<f32>,
    source_only: bool,
}

struct ParsedDoc {
    lines: Vec<ParsedLine>,
    tables: Vec<TableBlock>,
}

impl Layout {
    fn point(&self, pos: usize, fonts: &cpui::FontSystem) -> (usize, f32) {
        let mut chosen = self.lines.len().saturating_sub(1);
        for (index, line) in self.lines.iter().enumerate() {
            if pos >= line.start && pos <= line.end {
                chosen = index;
                break;
            }
        }
        let Some(line) = self.lines.get(chosen) else {
            return (0, 0.0);
        };
        let atoms = &self.atoms[line.atoms.clone()];
        if atoms.is_empty() {
            return (line.row_start, line.indent);
        }
        for atom in atoms {
            if atom.preedit.is_some() {
                continue;
            }
            if pos <= atom.src.start {
                return (atom.row, atom.x);
            }
            if pos < atom.src.end {
                if atom.replacement {
                    return (atom.row, atom.x);
                }
                let local = clamp_char_boundary(&atom.text, pos - atom.src.start);
                let dx = fonts.caret_x(atom.font, &atom.text, TextDirection::Ltr, local);
                return (atom.row, atom.x + dx);
            }
        }
        let last = atoms
            .iter()
            .rev()
            .find(|atom| atom.preedit.is_none())
            .unwrap_or_else(|| atoms.last().unwrap());
        (last.row, last.x + last.width)
    }

    fn preedit_point(
        &self,
        preedit: &str,
        cursor: Option<Range<usize>>,
        fonts: &cpui::FontSystem,
    ) -> Option<(usize, f32)> {
        let target = cursor.map_or(preedit.len(), |range| range.end.min(preedit.len()));
        let mut last = None;
        for atom in &self.atoms {
            let Some(range) = &atom.preedit else {
                continue;
            };
            if target <= range.start {
                return Some((atom.row, atom.x));
            }
            if target < range.end {
                let local = clamp_char_boundary(&atom.text, target - range.start);
                let dx = fonts.caret_x(atom.font, &atom.text, TextDirection::Ltr, local);
                return Some((atom.row, atom.x + dx));
            }
            last = Some((atom.row, atom.x + atom.width));
        }
        last
    }

    fn offset_at(&self, row: usize, x: f32, draft: &str, fonts: &cpui::FontSystem) -> usize {
        let target_row = row.min(self.rows.saturating_sub(1));
        let mut atoms = self
            .atoms
            .iter()
            .filter(|atom| atom.row == target_row && atom.preedit.is_none());
        let Some(first) = atoms.next() else {
            let line = self
                .lines
                .iter()
                .find(|line| line.row_start <= target_row && target_row < line.row_end)
                .or_else(|| self.lines.last());
            return line.map_or(draft.len(), |line| line.start.min(draft.len()));
        };
        if x <= first.x {
            return first.src.start.min(draft.len());
        }
        let mut last = first;
        for atom in std::iter::once(first).chain(atoms) {
            last = atom;
            if x < atom.x + atom.width {
                if atom.replacement {
                    return atom.src.start.min(draft.len());
                }
                let local = fonts.index_at(atom.font, &atom.text, TextDirection::Ltr, (x - atom.x).max(0.0));
                let local = clamp_char_boundary(&atom.text, local);
                return (atom.src.start + local).min(atom.src.end).min(draft.len());
            }
        }
        last.src.end.min(draft.len())
    }

    fn row_bounds(&self, row: usize) -> (usize, usize) {
        let mut bounds: Option<(usize, usize)> = None;
        for atom in &self.atoms {
            if atom.row != row || atom.preedit.is_some() {
                continue;
            }
            bounds = Some(match bounds {
                None => (atom.src.start, atom.src.end),
                Some((start, _)) => (start, atom.src.end),
            });
        }
        if let Some(bounds) = bounds {
            return bounds;
        }
        let line = self
            .lines
            .iter()
            .find(|line| line.row_start <= row && row < line.row_end)
            .or_else(|| self.lines.last());
        line.map_or((0, 0), |line| (line.start, line.end))
    }
}

#[cfg(test)]
fn build_layout(
    draft: &str,
    selection: Selection,
    composing: Option<(&str, Option<Range<usize>>)>,
    width: f32,
    theme: &Theme,
    fonts: &cpui::FontSystem,
) -> Layout {
    let doc = build_parsed_doc(draft, fonts, theme.font_size, theme.font_size_sm);
    build_layout_from_doc(draft, &doc, selection, composing, width, theme, fonts)
}

fn build_parsed_doc(
    draft: &str,
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
) -> ParsedDoc {
    let specs = classify_lines(draft);
    let tables = find_tables(draft, &specs, fonts, body_size, code_size);
    let lines = specs
        .into_iter()
        .map(|spec| {
            let mut atoms = Vec::new();
            parse_line(draft, &spec, false, fonts, body_size, code_size, &mut atoms);
            ParsedLine { spec, atoms }
        })
        .collect();
    ParsedDoc { lines, tables }
}

fn line_is_active(spec: &LineSpec, selection: Selection) -> bool {
    let range = selection.range();
    if selection.anchor == selection.caret {
        spec.start <= selection.caret && selection.caret <= spec.end
    } else {
        range.start <= spec.end && range.end > spec.start
    }
}

fn build_layout_from_doc(
    draft: &str,
    doc: &ParsedDoc,
    selection: Selection,
    composing: Option<(&str, Option<Range<usize>>)>,
    width: f32,
    theme: &Theme,
    fonts: &cpui::FontSystem,
) -> Layout {
    let body_size = theme.font_size;
    let code_size = theme.font_size_sm;
    let body_font = Font::ui(body_size);
    let metrics = fonts.metrics(body_font);
    let line_height = (metrics.ascent + metrics.descent).ceil().max(1.0);
    let row_height = (line_height + ROW_GAP).ceil().max(1.0);
    let mut layout = Layout {
        line_height,
        row_height,
        ascent: metrics.ascent,
        ..Layout::default()
    };
    let selection_range = selection.range();
    let composing_ref = composing
        .as_ref()
        .map(|(text, cursor)| (*text, cursor.as_ref()));
    let max_width = width.max(1.0);
    let mut rows = 0usize;
    let mut previous_code = false;
    let mut rendered_any = false;
    let mut line_index = 0usize;
    let mut table_index = 0usize;
    while line_index < doc.lines.len() {
        if table_index < doc.tables.len() && doc.tables[table_index].lines.start == line_index {
            let table = &doc.tables[table_index];
            let any_active = (table.lines.start..table.lines.end)
                .any(|index| line_is_active(&doc.lines[index].spec, selection));
            let total_width: f32 = table.column_widths.iter().sum();
            if table.source_only || any_active || total_width > max_width {
                for index in table.lines.clone() {
                    let spec = &doc.lines[index].spec;
                    let mut parsed = Vec::new();
                    parse_line(draft, spec, true, fonts, body_size, code_size, &mut parsed);
                    apply_composing(
                        &mut parsed,
                        spec,
                        composing_ref,
                        &selection_range,
                        fonts,
                        body_size,
                        code_size,
                    );
                    place_line(
                        &mut layout,
                        spec,
                        parsed,
                        true,
                        max_width,
                        body_size,
                        code_size,
                        theme,
                        &mut rows,
                        &mut previous_code,
                        &mut rendered_any,
                    );
                }
            } else {
                layout_table_rendered(
                    &mut layout,
                    doc,
                    table,
                    theme,
                    body_size,
                    code_size,
                    &mut rows,
                    &mut rendered_any,
                );
                previous_code = false;
            }
            line_index = table.lines.end;
            table_index += 1;
            continue;
        }
        let line = &doc.lines[line_index];
        let spec = &line.spec;
        let active = line_is_active(spec, selection);
        let mut parsed = if active {
            let mut out = Vec::new();
            parse_line(draft, spec, true, fonts, body_size, code_size, &mut out);
            out
        } else {
            line.atoms.clone()
        };
        apply_composing(
            &mut parsed,
            spec,
            composing_ref,
            &selection_range,
            fonts,
            body_size,
            code_size,
        );
        place_line(
            &mut layout,
            spec,
            parsed,
            active,
            max_width,
            body_size,
            code_size,
            theme,
            &mut rows,
            &mut previous_code,
            &mut rendered_any,
        );
        line_index += 1;
    }
    layout.rows = rows.max(1);
    layout
}

#[allow(clippy::too_many_arguments)]
fn apply_composing(
    parsed: &mut Vec<ParsedAtom>,
    spec: &LineSpec,
    composing: Option<(&str, Option<&Range<usize>>)>,
    selection_range: &Range<usize>,
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
) {
    let Some((text, cursor)) = composing else {
        return;
    };
    if !selection_range.is_empty() {
        parsed.retain(|atom| {
            atom.preedit.is_some()
                || atom.src.end <= selection_range.start
                || atom.src.start >= selection_range.end
        });
    }
    let at = selection_range.start;
    if spec.start <= at && at <= spec.end {
        let mut inserted = false;
        let mut with_preedit = Vec::with_capacity(parsed.len() + 1);
        for atom in std::mem::take(parsed) {
            if !inserted && atom.src.start >= at {
                push_preedit(text, cursor, at, fonts, body_size, &mut with_preedit);
                inserted = true;
            }
            with_preedit.push(atom);
        }
        if !inserted {
            push_preedit(text, cursor, at, fonts, body_size, &mut with_preedit);
        }
        *parsed = with_preedit;
    }
    measure_atoms(parsed, fonts, body_size, code_size);
}

#[allow(clippy::too_many_arguments)]
fn place_line(
    layout: &mut Layout,
    spec: &LineSpec,
    parsed: Vec<ParsedAtom>,
    active: bool,
    max_width: f32,
    body_size: f32,
    code_size: f32,
    theme: &Theme,
    rows: &mut usize,
    previous_code: &mut bool,
    rendered_any: &mut bool,
) {
    if *rendered_any {
        layout.rendered.push('\n');
    } else {
        *rendered_any = true;
    }
    let indent = match spec.kind {
        LineKind::Quote { .. } => QUOTE_INDENT,
        LineKind::Code | LineKind::CodeFenceOpen { .. } | LineKind::CodeFenceClose => CODE_INDENT,
        _ => 0.0,
    };
    let row_start = *rows;
    let atoms_start = layout.atoms.len();
    let mut x = indent;
    let mut row_used = false;
    for atom in parsed {
        let (font, color, bg) = appearance(&atom, theme, body_size, code_size);
        let atom_width = atom.width;
        if row_used && x + atom_width > max_width && atom_width > 0.0 {
            *rows += 1;
            x = indent;
        }
        let preedit = atom.preedit.clone();
        layout.rendered.push_str(&atom.text);
        layout.atoms.push(Atom {
            src: atom.src,
            text: atom.text,
            font,
            color,
            bg,
            strike: atom.flags.strike,
            preedit,
            replacement: atom.replacement,
            x,
            width: atom_width,
            row: *rows,
        });
        x += atom_width;
        row_used = true;
    }
    *rows += 1;
    let row_end = *rows;
    let atoms = atoms_start..layout.atoms.len();
    layout.lines.push(LineLayout {
        start: spec.start,
        end: spec.end,
        row_start,
        row_end,
        atoms,
        indent,
    });
    let quote = matches!(spec.kind, LineKind::Quote { .. });
    let code = matches!(
        spec.kind,
        LineKind::Code | LineKind::CodeFenceOpen { .. } | LineKind::CodeFenceClose
    );
    let divider = matches!(spec.kind, LineKind::Divider) && !active;
    if quote {
        layout.quote_rows.extend(row_start..row_end);
    }
    if divider {
        layout.divider_rows.push(row_start);
    }
    if code {
        if *previous_code && let Some(last) = layout.code_runs.last_mut() {
            if last.end == row_start {
                last.end = row_end;
            } else {
                layout.code_runs.push(row_start..row_end);
            }
        } else {
            layout.code_runs.push(row_start..row_end);
        }
    }
    *previous_code = code;
}

#[allow(clippy::too_many_arguments)]
fn layout_table_rendered(
    layout: &mut Layout,
    doc: &ParsedDoc,
    table: &TableBlock,
    theme: &Theme,
    body_size: f32,
    code_size: f32,
    rows: &mut usize,
    rendered_any: &mut bool,
) {
    let pad = body_size * 0.6;
    let mut row_cursor = table.rows.iter();
    for line_index in table.lines.clone() {
        let spec = &doc.lines[line_index].spec;
        if line_index == table.separator {
            let hidden_row = (*rows).saturating_sub(1);
            let atoms_start = layout.atoms.len();
            layout.lines.push(LineLayout {
                start: spec.start,
                end: spec.end,
                row_start: hidden_row,
                row_end: hidden_row,
                atoms: atoms_start..atoms_start,
                indent: 0.0,
            });
            continue;
        }
        let Some(row) = row_cursor.next() else {
            continue;
        };
        if *rendered_any {
            layout.rendered.push('\n');
        } else {
            *rendered_any = true;
        }
        let row_index = *rows;
        let atoms_start = layout.atoms.len();
        let mut column_x = 0.0f32;
        let mut row_text = String::new();
        for (column, cell) in row.cells.iter().enumerate() {
            let column_width = table.column_widths.get(column).copied().unwrap_or(0.0);
            let align = table.align.get(column).copied().unwrap_or(TableAlign::Left);
            let start_x = match align {
                TableAlign::Left => column_x + pad,
                TableAlign::Center => column_x + (column_width - cell.width).max(0.0) / 2.0,
                TableAlign::Right => column_x + column_width - pad - cell.width,
            };
            let mut x = start_x;
            if !row_text.is_empty() && !cell.atoms.is_empty() {
                row_text.push(' ');
            }
            for atom in &cell.atoms {
                let (font, color, bg) = appearance(atom, theme, body_size, code_size);
                layout.atoms.push(Atom {
                    src: atom.src.clone(),
                    text: atom.text.clone(),
                    font,
                    color,
                    bg,
                    strike: atom.flags.strike,
                    preedit: atom.preedit.clone(),
                    replacement: atom.replacement,
                    x,
                    width: atom.width,
                    row: row_index,
                });
                row_text.push_str(&atom.text);
                x += atom.width;
            }
            column_x += column_width;
        }
        layout.rendered.push_str(&row_text);
        *rows = row_index + 1;
        let atoms = atoms_start..layout.atoms.len();
        layout.lines.push(LineLayout {
            start: spec.start,
            end: spec.end,
            row_start: row_index,
            row_end: *rows,
            atoms,
            indent: 0.0,
        });
    }
}

fn table_line_body(draft: &str, spec: &LineSpec) -> Option<(usize, usize)> {
    let line = &draft[spec.start..spec.end];
    let trimmed = line.trim();
    if trimmed.len() < 2 {
        return None;
    }
    let body_start = spec.start + (line.len() - line.trim_start().len());
    let body_end = spec.start + line.trim_end().len();
    let body = &draft[body_start..body_end];
    (body.len() >= 2 && body.starts_with('|') && body.ends_with('|'))
        .then_some((body_start, body_end))
}

fn table_line_candidate(draft: &str, spec: &LineSpec) -> bool {
    matches!(spec.kind, LineKind::Normal) && table_line_body(draft, spec).is_some()
}

fn trim_cell_range(draft: &str, start: usize, end: usize) -> Range<usize> {
    let segment = &draft[start..end];
    let left = segment.len() - segment.trim_start().len();
    let right = segment.trim_end().len();
    if right <= left {
        let at = start + left.min(segment.len());
        at..at
    } else {
        start + left..start + right
    }
}

fn parse_table_cells(draft: &str, body_start: usize, body_end: usize) -> Vec<Range<usize>> {
    let bytes = draft.as_bytes();
    let mut cells = Vec::new();
    let mut segment_start = body_start + 1;
    let mut index = body_start + 1;
    while index < body_end {
        if bytes[index] == b'|' {
            cells.push(trim_cell_range(draft, segment_start, index));
            segment_start = index + 1;
        }
        index += 1;
    }
    cells
}

fn parse_table_align(text: &str) -> Option<TableAlign> {
    let (left, rest) = match text.strip_prefix(':') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (right, dashes) = match rest.strip_suffix(':') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    if dashes.len() < 3 || !dashes.bytes().all(|byte| byte == b'-') {
        return None;
    }
    Some(match (left, right) {
        (true, true) => TableAlign::Center,
        (false, true) => TableAlign::Right,
        _ => TableAlign::Left,
    })
}

fn parse_table_separator(
    draft: &str,
    body_start: usize,
    body_end: usize,
) -> Option<Vec<TableAlign>> {
    let cells = parse_table_cells(draft, body_start, body_end);
    if cells.is_empty() {
        return None;
    }
    cells
        .into_iter()
        .map(|range| parse_table_align(draft[range].trim()))
        .collect()
}

fn find_tables(
    draft: &str,
    specs: &[LineSpec],
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
) -> Vec<TableBlock> {
    let mut tables = Vec::new();
    let mut index = 0usize;
    while index < specs.len() {
        if !table_line_candidate(draft, &specs[index]) {
            index += 1;
            continue;
        }
        let run_start = index;
        while index < specs.len() && table_line_candidate(draft, &specs[index]) {
            index += 1;
        }
        let run_end = index;
        if run_end - run_start < 2 {
            continue;
        }
        let Some((header_start, header_end)) = table_line_body(draft, &specs[run_start]) else {
            continue;
        };
        let Some((separator_start, separator_end)) =
            table_line_body(draft, &specs[run_start + 1])
        else {
            continue;
        };
        let Some(align) = parse_table_separator(draft, separator_start, separator_end) else {
            continue;
        };
        let header_cells = parse_table_cells(draft, header_start, header_end);
        let mut source_only = header_cells.len() != align.len();
        let mut rows = Vec::new();
        if !source_only {
            for line_index in run_start..run_end {
                if line_index == run_start + 1 {
                    continue;
                }
                let Some((body_start, body_end)) = table_line_body(draft, &specs[line_index])
                else {
                    source_only = true;
                    break;
                };
                let cells = parse_table_cells(draft, body_start, body_end);
                if cells.len() != align.len() {
                    source_only = true;
                    break;
                }
                let header = line_index == run_start;
                let mut row_cells = Vec::with_capacity(cells.len());
                for range in cells {
                    let mut atoms = Vec::new();
                    parse_inline(
                        draft,
                        range,
                        Flags::default(),
                        fonts,
                        body_size,
                        code_size,
                        &mut atoms,
                    );
                    if header {
                        for atom in &mut atoms {
                            atom.flags.bold = true;
                        }
                    }
                    measure_atoms(&mut atoms, fonts, body_size, code_size);
                    let width = atoms.iter().map(|atom| atom.width).sum();
                    row_cells.push(TableCell { atoms, width });
                }
                rows.push(TableRow { cells: row_cells });
            }
        }
        if source_only {
            rows.clear();
        }
        let mut column_widths = Vec::new();
        if !source_only {
            let pad = body_size * 0.6;
            for column in 0..align.len() {
                let max_width = rows
                    .iter()
                    .map(|row| row.cells[column].width)
                    .fold(0.0, f32::max);
                column_widths.push(max_width + pad * 2.0);
            }
        }
        tables.push(TableBlock {
            lines: run_start..run_end,
            separator: run_start + 1,
            align,
            rows,
            column_widths,
            source_only,
        });
    }
    tables
}

fn classify_lines(draft: &str) -> Vec<LineSpec> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (index, ch) in draft.char_indices() {
        if ch == '\n' {
            ranges.push((start, index));
            start = index + 1;
        }
    }
    ranges.push((start, draft.len()));
    let mut fence: Option<(char, usize)> = None;
    let mut specs = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let line = &draft[start..end];
        let trimmed = line.trim_start_matches([' ', '\t']);
        let ws = line.len() - trimmed.len();
        let kind = if let Some((marker, count)) = fence {
            let run = trimmed.chars().take_while(|&ch| ch == marker).count();
            if run >= count && trimmed[count..].trim().is_empty() {
                fence = None;
                LineKind::CodeFenceClose
            } else {
                LineKind::Code
            }
        } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = trimmed.chars().next().unwrap();
            let count = trimmed.chars().take_while(|&ch| ch == marker).count();
            fence = Some((marker, count));
            LineKind::CodeFenceOpen { content: start + ws + count }
        } else if trimmed.is_empty() {
            LineKind::Normal
        } else if let Some((count, rest)) = heading(trimmed) {
            let content = start + ws + count + usize::from(rest.starts_with(' '));
            LineKind::Heading { content }
        } else if is_divider(trimmed) {
            LineKind::Divider
        } else if trimmed.starts_with('>') {
            let mut content = start + ws + 1;
            if draft.as_bytes().get(content) == Some(&b' ') {
                content += 1;
            }
            LineKind::Quote { content }
        } else if let Some(kind) = list_marker(draft, start, end, ws) {
            kind
        } else {
            LineKind::Normal
        };
        specs.push(LineSpec { start, end, kind });
    }
    specs
}

fn heading(trimmed: &str) -> Option<(usize, &str)> {
    let count = trimmed.chars().take_while(|&ch| ch == '#').count();
    if !(1..=6).contains(&count) {
        return None;
    }
    let rest = &trimmed[count..];
    if rest.is_empty() || rest.starts_with(' ') {
        Some((count, rest))
    } else {
        None
    }
}

fn is_divider(trimmed: &str) -> bool {
    let Some(marker) = trimmed.chars().next() else {
        return false;
    };
    matches!(marker, '-' | '*' | '_')
        && trimmed.chars().count() >= 3
        && trimmed.chars().all(|ch| ch == marker)
}

fn list_marker(draft: &str, start: usize, end: usize, ws: usize) -> Option<LineKind> {
    let body = &draft[start + ws..end];
    let bytes = body.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'-' | b'*' | b'+') && bytes[1] == b' ' {
        let mut marker_end = start + ws + 2;
        if let Some((checked, after)) = task_marker(draft, marker_end, end) {
            marker_end = after;
            return Some(LineKind::List { marker_end, ordered: false, task: Some(checked) });
        }
        return Some(LineKind::List { marker_end, ordered: false, task: None });
    }
    let mut digits = 0usize;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0
        && digits + 1 < bytes.len()
        && matches!(bytes[digits], b'.' | b')')
        && bytes[digits + 1] == b' '
    {
        let marker_end = start + ws + digits + 2;
        return Some(LineKind::List { marker_end, ordered: true, task: None });
    }
    None
}

fn task_marker(draft: &str, at: usize, end: usize) -> Option<(bool, usize)> {
    let bytes = draft.as_bytes();
    if at + 3 <= end && bytes[at] == b'[' && bytes[at + 2] == b']' {
        let checked = match bytes[at + 1] {
            b' ' => false,
            b'x' | b'X' => true,
            _ => return None,
        };
        let mut marker_end = at + 3;
        if marker_end < end && bytes[marker_end] == b' ' {
            marker_end += 1;
        }
        return Some((checked, marker_end));
    }
    None
}

fn parse_line(
    draft: &str,
    spec: &LineSpec,
    active: bool,
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
    out: &mut Vec<ParsedAtom>,
) {
    let mut raw = Flags::default();
    match spec.kind {
        LineKind::Normal => {
            if active {
                push_clusters(draft, spec.start..spec.end, raw, fonts, Font::ui(body_size), out);
            } else {
                parse_inline(draft, spec.start..spec.end, raw, fonts, body_size, code_size, out);
            }
        }
        LineKind::Heading { content } => {
            raw.bold = true;
            if active {
                push_clusters(draft, spec.start..spec.end, raw, fonts, Font::ui(body_size), out);
            } else {
                parse_inline(
                    draft,
                    content.min(spec.end)..spec.end,
                    raw,
                    fonts,
                    body_size,
                    code_size,
                    out,
                );
            }
        }
        LineKind::Quote { content } => {
            raw.muted = true;
            if active {
                push_clusters(draft, spec.start..spec.end, raw, fonts, Font::ui(body_size), out);
            } else {
                parse_inline(
                    draft,
                    content.min(spec.end)..spec.end,
                    raw,
                    fonts,
                    body_size,
                    code_size,
                    out,
                );
            }
        }
        LineKind::List { marker_end, ordered, task } => {
            if active {
                push_clusters(draft, spec.start..spec.end, Flags::default(), fonts, Font::ui(body_size), out);
            } else {
                let marker_end = marker_end.min(spec.end);
                let (marker_text, muted) = if let Some(checked) = task {
                    (if checked { "☑ ".to_owned() } else { "☐ ".to_owned() }, !checked)
                } else if ordered {
                    (draft[spec.start..marker_end].trim_start().to_owned(), true)
                } else {
                    ("• ".to_owned(), true)
                };
                let mut marker = ParsedAtom::new(spec.start..marker_end, &marker_text);
                marker.flags.muted = muted;
                marker.replacement = true;
                out.push(marker);
                parse_inline(
                    draft,
                    marker_end..spec.end,
                    Flags::default(),
                    fonts,
                    body_size,
                    code_size,
                    out,
                );
            }
        }
        LineKind::Divider => {
            if active {
                push_clusters(draft, spec.start..spec.end, raw, fonts, Font::ui(body_size), out);
            }
        }
        LineKind::CodeFenceOpen { content } => {
            raw.code_block = true;
            raw.muted = true;
            if active {
                push_clusters(draft, spec.start..spec.end, raw, fonts, Font::mono(code_size), out);
            } else {
                let content = content.min(spec.end);
                let rest = &draft[content..spec.end];
                let trimmed = rest.trim();
                if !trimmed.is_empty() {
                    let leading = rest.len() - rest.trim_start().len();
                    let from = content + leading;
                    push_clusters(
                        draft,
                        from..from + trimmed.len(),
                        raw,
                        fonts,
                        Font::mono(code_size),
                        out,
                    );
                }
            }
        }
        LineKind::CodeFenceClose => {
            raw.code_block = true;
            raw.muted = true;
            if active {
                push_clusters(draft, spec.start..spec.end, raw, fonts, Font::mono(code_size), out);
            }
        }
        LineKind::Code => {
            raw.code_block = true;
            push_clusters(draft, spec.start..spec.end, raw, fonts, Font::mono(code_size), out);
        }
    }
    measure_atoms(out, fonts, body_size, code_size);
}

fn measure_atoms(
    atoms: &mut [ParsedAtom],
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
) {
    for atom in atoms {
        let font = font_for(atom.flags, body_size, code_size);
        atom.width = if atom.text.is_empty() {
            0.0
        } else {
            fonts.measure(font, &atom.text)
        };
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_inline(
    draft: &str,
    range: Range<usize>,
    base: Flags,
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
    out: &mut Vec<ParsedAtom>,
) {
    let text = &draft[range.clone()];
    let bytes = text.as_bytes();
    let mut plain = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let pair = match bytes[i] {
            b'*' => {
                if bytes.get(i + 1) == Some(&b'*') {
                    Some(("**", true, false))
                } else {
                    Some(("*", false, true))
                }
            }
            b'~' if bytes.get(i + 1) == Some(&b'~') => Some(("~~", false, false)),
            b'`' => Some(("`", false, false)),
            _ => None,
        };
        if let Some((marker, bold, italic)) = pair {
            let inner = i + marker.len();
            if let Some(close) = find_marker(text, inner, marker) {
                if inner < close {
                    let mut flags = base;
                    if bold {
                        flags.bold = !base.bold;
                    }
                    if italic {
                        flags.italic = !base.italic;
                    }
                    if marker == "~~" {
                        flags.strike = true;
                    }
                    if marker == "`" {
                        flags.code = true;
                    }
                    flush_plain(draft, range.start, plain, i, base, fonts, body_size, code_size, out);
                    let inner_range = range.start + inner..range.start + close;
                    if marker == "`" {
                        let font = font_for(flags, body_size, code_size);
                        push_clusters(draft, inner_range, flags, fonts, font, out);
                    } else {
                        parse_inline(draft, inner_range, flags, fonts, body_size, code_size, out);
                    }
                    i = close + marker.len();
                    plain = i;
                    continue;
                }
            }
        }
        if bytes[i] == b'[' && !base.link {
            if let Some((text_end, url_end)) = link_bounds(text, i) {
                flush_plain(draft, range.start, plain, i, base, fonts, body_size, code_size, out);
                let mut link_flags = base;
                link_flags.link = true;
                parse_inline(
                    draft,
                    range.start + i + 1..range.start + text_end,
                    link_flags,
                    fonts,
                    body_size,
                    code_size,
                    out,
                );
                let mut gap = ParsedAtom::new(range.start + text_end..range.start + text_end + 2, " ");
                gap.flags = base;
                gap.flags.muted = true;
                gap.replacement = true;
                out.push(gap);
                let mut url_flags = base;
                url_flags.muted = true;
                let url_font = Font::ui(body_size);
                push_clusters(
                    draft,
                    range.start + text_end + 2..range.start + url_end,
                    url_flags,
                    fonts,
                    url_font,
                    out,
                );
                i = url_end;
                plain = i;
                continue;
            }
        }
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    flush_plain(draft, range.start, plain, bytes.len(), base, fonts, body_size, code_size, out);
}

#[allow(clippy::too_many_arguments)]
fn flush_plain(
    draft: &str,
    base_offset: usize,
    from: usize,
    to: usize,
    flags: Flags,
    fonts: &cpui::FontSystem,
    body_size: f32,
    code_size: f32,
    out: &mut Vec<ParsedAtom>,
) {
    if from >= to {
        return;
    }
    let font = font_for(flags, body_size, code_size);
    push_clusters(draft, base_offset + from..base_offset + to, flags, fonts, font, out);
}

fn find_marker(text: &str, from: usize, marker: &str) -> Option<usize> {
    let mut i = from;
    while i < text.len() {
        if text[i..].starts_with(marker) {
            return Some(i);
        }
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

/// 返回链接文字的结束位置与 `]` 后 URL 的结束位置。
fn link_bounds(text: &str, open: usize) -> Option<(usize, usize)> {
    let mut i = open + 1;
    while i < text.len() {
        match text.as_bytes()[i] {
            b'[' => return None,
            b']' if text.as_bytes().get(i + 1) == Some(&b'(') => {
                let mut j = i + 2;
                while j < text.len() {
                    if text.as_bytes()[j] == b')' && j > i + 2 {
                        if i > open + 1 {
                            return Some((i, j + 1));
                        }
                        return None;
                    }
                    let ch = text[j..].chars().next().unwrap();
                    j += ch.len_utf8();
                }
                return None;
            }
            _ => {}
        }
        let ch = text[i..].chars().next().unwrap();
        i += ch.len_utf8();
    }
    None
}

fn push_clusters(
    draft: &str,
    range: Range<usize>,
    flags: Flags,
    fonts: &cpui::FontSystem,
    font: Font,
    out: &mut Vec<ParsedAtom>,
) {
    if range.start >= range.end {
        return;
    }
    let slice = &draft[range.clone()];
    let before = out.len();
    // shortcut: 每个视觉簇一个原子，复杂拉丁连字簇内点击会落到簇起点；需逐字符命中时换成按字素切分
    fonts.clusters(font, slice, TextDirection::Ltr, |cluster| {
        let text = slice[cluster.range.clone()].to_owned();
        out.push(ParsedAtom {
            src: range.start + cluster.range.start..range.start + cluster.range.end,
            text,
            flags,
            preedit: None,
            replacement: false,
            width: 0.0,
        });
    });
    if out.len() == before {
        out.push(ParsedAtom {
            src: range.clone(),
            text: slice.to_owned(),
            flags,
            preedit: None,
            replacement: false,
            width: 0.0,
        });
    }
}

fn push_preedit(
    text: &str,
    cursor: Option<&Range<usize>>,
    at: usize,
    fonts: &cpui::FontSystem,
    body_size: f32,
    out: &mut Vec<ParsedAtom>,
) {
    if text.is_empty() {
        return;
    }
    let font = Font::ui(body_size);
    let converting = |range: &Range<usize>| {
        cursor.is_some_and(|cursor| {
            !cursor.is_empty() && range.start < cursor.end && range.end > cursor.start
        })
    };
    let before = out.len();
    fonts.clusters(font, text, TextDirection::Ltr, |cluster| {
        let mut flags = Flags::default();
        flags.preedit = true;
        flags.converting = converting(&cluster.range);
        out.push(ParsedAtom {
            src: at..at,
            text: text[cluster.range.clone()].to_owned(),
            flags,
            preedit: Some(cluster.range),
            replacement: true,
            width: 0.0,
        });
    });
    if out.len() == before {
        let mut flags = Flags::default();
        flags.preedit = true;
        flags.converting = converting(&(0..text.len()));
        out.push(ParsedAtom {
            src: at..at,
            text: text.to_owned(),
            flags,
            preedit: Some(0..text.len()),
            replacement: true,
            width: 0.0,
        });
    }
}

fn font_for(flags: Flags, body_size: f32, code_size: f32) -> Font {
    let mut font = if flags.code || flags.code_block {
        Font::mono(code_size)
    } else {
        Font::ui(body_size)
    };
    if flags.bold {
        font = font.bold();
    }
    if flags.italic {
        font = font.italic();
    }
    font
}

fn code_background(theme: &Theme) -> Color {
    if theme.is_dark() {
        Color::hex(0x000000).alpha(0.18)
    } else {
        Color::hex(0x000000).alpha(0.045)
    }
}

fn inline_code_background(theme: &Theme) -> Color {
    if theme.is_dark() {
        theme.foreground.alpha(0.12)
    } else {
        theme.foreground.alpha(0.07)
    }
}

fn appearance(atom: &ParsedAtom, theme: &Theme, body_size: f32, code_size: f32) -> (Font, Color, Option<Color>) {
    let font = font_for(atom.flags, body_size, code_size);
    let color = if atom.flags.link {
        theme.accent
    } else if atom.flags.muted {
        theme.muted_foreground
    } else {
        theme.foreground
    };
    let bg = if atom.flags.converting {
        Some(theme.accent.alpha(0.22))
    } else if atom.flags.code && !atom.flags.code_block {
        Some(inline_code_background(theme))
    } else {
        None
    };
    (font, color, bg)
}

fn rendered_text(layout: &Layout) -> &str {
    &layout.rendered
}

fn selection_rects(layout: &Layout, selection: Selection, fonts: &cpui::FontSystem) -> Vec<SelectRect> {
    let range = selection.range();
    if range.is_empty() {
        return Vec::new();
    }
    let mut rects = Vec::new();
    for atom in &layout.atoms {
        if atom.preedit.is_some() || atom.src.end <= range.start || atom.src.start >= range.end {
            continue;
        }
        let x = if atom.src.start >= range.start {
            atom.x
        } else {
            let local = clamp_char_boundary(&atom.text, range.start.min(atom.src.end) - atom.src.start);
            atom.x + fonts.caret_x(atom.font, &atom.text, TextDirection::Ltr, local)
        };
        let end_x = if atom.src.end <= range.end {
            atom.x + atom.width
        } else {
            let local = clamp_char_boundary(&atom.text, range.end.min(atom.src.end) - atom.src.start);
            atom.x + fonts.caret_x(atom.font, &atom.text, TextDirection::Ltr, local)
        };
        if end_x > x {
            rects.push(SelectRect { row: atom.row, x, w: end_x - x });
        } else if rects.last().is_none_or(|last| last.row != atom.row) {
            rects.push(SelectRect { row: atom.row, x, w: 0.0 });
        }
    }
    rects
}

/// 查找命中高亮使用的范围矩形；与选区不同，不补零宽占位。
fn range_rects(layout: &Layout, range: Range<usize>, fonts: &cpui::FontSystem) -> Vec<SelectRect> {
    if range.is_empty() {
        return Vec::new();
    }
    let mut rects = Vec::new();
    for atom in &layout.atoms {
        if atom.preedit.is_some() || atom.src.end <= range.start || atom.src.start >= range.end {
            continue;
        }
        let x = if atom.src.start >= range.start {
            atom.x
        } else {
            let local = clamp_char_boundary(&atom.text, range.start.min(atom.src.end) - atom.src.start);
            atom.x + fonts.caret_x(atom.font, &atom.text, TextDirection::Ltr, local)
        };
        let end_x = if atom.src.end <= range.end {
            atom.x + atom.width
        } else {
            let local = clamp_char_boundary(&atom.text, range.end.min(atom.src.end) - atom.src.start);
            atom.x + fonts.caret_x(atom.font, &atom.text, TextDirection::Ltr, local)
        };
        if end_x > x {
            rects.push(SelectRect { row: atom.row, x, w: end_x - x });
        }
    }
    rects
}

/// 大小写不敏感地在字符边界上找不重叠命中，返回源字符串字节范围。
fn find_matches(draft: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() || draft.is_empty() {
        return Vec::new();
    }
    let lowered_query: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if lowered_query.is_empty() {
        return Vec::new();
    }
    let mut chars: Vec<(char, usize, usize)> = Vec::new();
    for (start, ch) in draft.char_indices() {
        let end = start + ch.len_utf8();
        for lower in ch.to_lowercase() {
            chars.push((lower, start, end));
        }
    }
    let qlen = lowered_query.len();
    let mut out = Vec::new();
    let mut index = 0usize;
    while index + qlen <= chars.len() {
        let hit = (0..qlen).all(|offset| chars[index + offset].0 == lowered_query[offset]);
        let starts_char = index == 0 || chars[index - 1].1 != chars[index].1;
        let ends_char = index + qlen == chars.len() || chars[index + qlen].1 != chars[index + qlen - 1].1;
        if hit && starts_char && ends_char {
            let start = chars[index].1;
            let end = chars[index + qlen - 1].2;
            out.push(start..end);
            index += qlen;
        } else {
            index += 1;
        }
    }
    out
}

fn paint_model(paint: &PaintModel, frame: &mut Frame<'_>, rect: Rect) {
    if paint.layout.rows == 0 || rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let top = rect.y;
    let bottom = rect.y + rect.h;
    let scroll_y = paint.scroll_row as f32 * paint.row_height;
    let row_y = |row: usize| top + row as f32 * paint.row_height - scroll_y;
    let row_visible = |row: usize| row_y(row) + paint.row_height > top && row_y(row) < bottom;
    let baseline = |row: usize| row_y(row) + (paint.row_height - paint.line_height) / 2.0 + paint.ascent;
    let text_top = |row: usize| row_y(row) + (paint.row_height - paint.line_height) / 2.0;
    frame.within(rect, |frame| {
        for run in &paint.layout.code_runs {
            for row in run.start..run.end.min(paint.layout.rows) {
                if !row_visible(row) {
                    continue;
                }
                let y0 = row_y(row).max(top);
                let y1 = (row_y(row) + paint.row_height).min(bottom);
                if y1 > y0 {
                    frame.rect(Rect::new(rect.x, y0, rect.w, y1 - y0), paint.code_bg);
                }
            }
        }
        let quote_rows = &paint.layout.quote_rows;
        let mut index = 0usize;
        while index < quote_rows.len() {
            let start = quote_rows[index];
            let mut end = start + 1;
            index += 1;
            while index < quote_rows.len() && quote_rows[index] == end {
                end += 1;
                index += 1;
            }
            let y0 = (row_y(start) + (paint.row_height - paint.line_height) / 2.0).max(top);
            let y1 = (row_y(end - 1) + (paint.row_height + paint.line_height) / 2.0).min(bottom);
            if y1 > y0 {
                frame.rounded(Rect::new(rect.x + 2.0, y0, QUOTE_BAR, y1 - y0), 1.5, paint.divider_color);
            }
        }
        let atoms = &paint.layout.atoms;
        let mut index = 0usize;
        while index < atoms.len() {
            let atom = &atoms[index];
            let Some(bg) = atom.bg else {
                index += 1;
                continue;
            };
            let row = atom.row;
            let from = atom.x;
            let mut to = atom.x + atom.width;
            index += 1;
            while index < atoms.len() {
                let next = &atoms[index];
                if next.row == row && next.bg == Some(bg) && (next.x - to).abs() < 0.5 {
                    to = next.x + next.width;
                    index += 1;
                } else {
                    break;
                }
            }
            if row_visible(row) && to > from {
                frame.rounded(
                    Rect::new(rect.x + from, text_top(row), to - from, paint.line_height),
                    3.0,
                    bg,
                );
            }
        }
        for (items, color) in [
            (&paint.find_highlights, paint.find_match_color),
            (&paint.selections, paint.selection_color),
            (&paint.find_current, paint.find_current_color),
        ] {
            for item in items {
                if !row_visible(item.row) {
                    continue;
                }
                let y = text_top(item.row);
                let x = rect.x + item.x;
                let right = (rect.x + rect.w).min(x + item.w);
                if right > x {
                    frame.rect(Rect::new(x, y, right - x, paint.line_height), color);
                }
            }
        }
        for atom in &paint.layout.atoms {
            if !row_visible(atom.row) {
                continue;
            }
            let x = rect.x + atom.x;
            let baseline_y = baseline(atom.row);
            frame.text(atom.font, (x, baseline_y), &atom.text, atom.color, rect);
            if atom.strike {
                let line_y = baseline_y - paint.line_height * 0.3;
                frame.rect(Rect::new(x, line_y, atom.width, 1.0), atom.color);
            }
            if atom.preedit.is_some() {
                let underline_y = baseline_y + 2.0;
                frame.rect(
                    Rect::new(x, underline_y, atom.width, 1.0),
                    paint.preedit_color.alpha(0.7),
                );
            }
        }
        for &row in &paint.layout.divider_rows {
            if !row_visible(row) {
                continue;
            }
            let y = row_y(row) + paint.row_height / 2.0;
            frame.rect(
                Rect::new(rect.x + 1.0, y, (rect.w - 2.0).max(0.0), 1.0),
                paint.divider_color,
            );
        }
        if let Some(placeholder) = &paint.placeholder {
            frame.text(
                paint.body_font,
                (rect.x, baseline(0)),
                placeholder,
                paint.placeholder_color,
                rect,
            );
        }
        if let Some(caret) = paint.caret {
            if caret.row >= paint.scroll_row && caret.row < paint.scroll_row + paint.shown_rows {
                let x = rect.x + caret.x;
                frame.rect(
                    Rect::new(x, text_top(caret.row), 1.5, paint.line_height),
                    paint.caret_color,
                );
            }
        }
    });
}

fn prev_boundary(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    if at == 0 {
        return 0;
    }
    let mut prev = 0;
    for (index, _) in text[..at].char_indices() {
        prev = index;
    }
    prev
}

fn next_boundary(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    if at >= text.len() {
        return text.len();
    }
    let Some(ch) = text[at..].chars().next() else {
        return text.len();
    };
    at + ch.len_utf8()
}

fn prev_word(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    let mut index = at;
    while index > 0 {
        let ch = text[..index].chars().next_back().unwrap();
        if !ch.is_whitespace() {
            break;
        }
        index -= ch.len_utf8();
    }
    while index > 0 {
        let ch = text[..index].chars().next_back().unwrap();
        if ch.is_whitespace() {
            break;
        }
        index -= ch.len_utf8();
    }
    index
}

fn next_word(text: &str, at: usize) -> usize {
    let at = at.min(text.len());
    let mut index = at;
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap();
        if ch.is_whitespace() {
            break;
        }
        index += ch.len_utf8();
    }
    while index < text.len() {
        let ch = text[index..].chars().next().unwrap();
        if !ch.is_whitespace() {
            break;
        }
        index += ch.len_utf8();
    }
    index
}

fn word_bounds(text: &str, at: usize) -> (usize, usize) {
    fn is_word(ch: char) -> bool {
        ch.is_alphanumeric() || ch == '_'
    }
    let at = at.min(text.len());
    let mut start = at;
    while start > 0 {
        let ch = text[..start].chars().next_back().unwrap();
        if !is_word(ch) {
            break;
        }
        start -= ch.len_utf8();
    }
    let mut end = at;
    while end < text.len() {
        let ch = text[end..].chars().next().unwrap();
        if !is_word(ch) {
            break;
        }
        end += ch.len_utf8();
    }
    if start == end {
        if end < text.len() {
            end = next_boundary(text, end);
        } else if start > 0 {
            start = prev_boundary(text, start);
        }
    }
    (start, end)
}

fn clamp_char_boundary(text: &str, mut local: usize) -> usize {
    local = local.min(text.len());
    while local > 0 && !text.is_char_boundary(local) {
        local -= 1;
    }
    local
}

fn row_at(y: f32, row_height: f32, rows: usize) -> usize {
    if row_height <= 0.0 || rows == 0 {
        return 0;
    }
    ((y.max(0.0) / row_height).floor() as usize).min(rows - 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{FontSet, FontSystem};

    fn fonts() -> FontSystem {
        FontSystem::new(&FontSet::default()).unwrap()
    }

    fn editor_layout<'a>(
        draft: &str,
        selection: Selection,
        composing: Option<(&str, Option<Range<usize>>)>,
        width: f32,
        theme: &Theme,
        fonts: &'a FontSystem,
    ) -> Layout {
        build_layout(draft, selection, composing, width, theme, fonts)
    }

    #[test]
    fn hidden_markup_keeps_source_offsets_and_active_line_shows_source() {
        let fonts = fonts();
        let theme = Theme::light();
        let first = "**粗** 正文";
        let draft = format!("{first}\n尾");
        let hidden = editor_layout(&draft, Selection::at(draft.len()), None, 400.0, &theme, &fonts);
        let hidden_text = rendered_text(&hidden);
        let lines: Vec<&str> = hidden_text.lines().collect();
        assert_eq!(lines[0], "粗 正文");
        let (row_before, x_before) = hidden.point(0, &fonts);
        let (row_content, x_content) = hidden.point(2, &fonts);
        assert_eq!((row_before, row_content), (0, 0));
        assert!((x_before - x_content).abs() < 0.01);
        let active = editor_layout(&draft, Selection::at(3), None, 400.0, &theme, &fonts);
        assert_eq!(rendered_text(&active).lines().next().unwrap(), first);
        let (row_end, x_end) = active.point(first.len(), &fonts);
        assert_eq!(row_end, 0);
        assert!(x_end > x_content);
    }

    #[test]
    fn lists_quotes_and_fences_render_markers_on_inactive_lines() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "- 一\n- [x] 二\n1. 三\n> 引\n```rust\nlet x = 1;\n```\n尾部";
        let layout = editor_layout(draft, Selection::at(draft.len()), None, 400.0, &theme, &fonts);
        let text = rendered_text(&layout);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "• 一");
        assert_eq!(lines[1], "☑ 二");
        assert_eq!(lines[2], "1. 三");
        assert_eq!(lines[3], "引");
        assert_eq!(lines[4], "rust");
        assert_eq!(lines[5], "let x = 1;");
        assert_eq!(lines[6], "");
        assert_eq!(lines[7], "尾部");
        assert!(layout.code_runs.iter().any(|run| run.start <= 4 && run.end >= 7), "{:?}", layout.code_runs);
        assert!(layout.quote_rows.contains(&3));
        let active = editor_layout(draft, Selection::at(3), None, 400.0, &theme, &fonts);
        assert!(rendered_text(&active).lines().next().unwrap().starts_with("- 一"));
    }

    #[test]
    fn long_line_wraps_and_click_maps_back_to_source_offset() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "abcdefghijklmnopqrstuvwxyz";
        let layout = editor_layout(draft, Selection::at(draft.len()), None, 40.0, &theme, &fonts);
        assert!(layout.rows > 1, "rows={}", layout.rows);
        let (row, x) = layout.point(10, &fonts);
        assert_eq!(layout.offset_at(row, x, draft, &fonts), 10);
        let (row, x) = layout.point(26, &fonts);
        assert_eq!(layout.offset_at(row, x, draft, &fonts), 26);
    }

    #[test]
    fn preedit_splits_the_caret_atom_and_has_a_separate_caret_point() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "ab";
        let layout = editor_layout(draft, Selection::at(1), Some(("ni", Some(0..1))), 200.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), "anib");
        let (row, x) = layout.preedit_point("ni", Some(0..1), &fonts).unwrap();
        let expected = fonts.measure(Font::ui(theme.font_size), "an");
        assert_eq!(row, 0);
        assert!((x - expected).abs() < 0.5, "{x} vs {expected}");
        assert!(layout.atoms.iter().any(|atom| atom.preedit.is_some()));
    }

    #[test]
    fn typing_merges_into_one_undo_step_and_other_edits_split_it() {
        let mut editor = Editor::default();
        let mut draft = String::new();
        assert!(editor.insert(&mut draft, "a", EditKind::Typing));
        assert!(editor.insert(&mut draft, "b", EditKind::Typing));
        assert!(editor.insert(&mut draft, "c", EditKind::Other));
        assert!(editor.delete_backward(&mut draft));
        assert_eq!(draft, "ab");
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "abc");
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "ab");
        assert!(editor.redo(&mut draft));
        assert_eq!(draft, "abc");
        editor.selection = Selection::at(0);
        assert!(editor.delete_forward(&mut draft));
        assert_eq!(draft, "bc");
    }

    #[test]
    fn table_detection_hides_pipes_and_separator_and_allows_leading_spaces() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "  | 名称 | 数量 |\n  | :--- | ---: |\n  | 苹果 | 12 |\n  | 香蕉 | 5 |\n尾";
        let layout = editor_layout(draft, Selection::at(draft.len()), None, 400.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), "名称 数量\n苹果 12\n香蕉 5\n尾");
        assert_eq!(layout.rows, 4);
        assert!(!rendered_text(&layout).contains('|'));
        let cell_atoms = |text: &str| {
            let start = draft.find(text).unwrap();
            let end = start + text.len();
            layout
                .atoms
                .iter()
                .filter(move |atom| atom.src.start >= start && atom.src.end <= end)
        };
        let header: Vec<_> = cell_atoms("名称").collect();
        assert!(!header.is_empty());
        assert!(
            header.iter().all(|atom| atom.font == Font::ui(theme.font_size).bold()),
            "表头应加粗且不放大字号"
        );
        let body: Vec<_> = cell_atoms("苹果").collect();
        assert!(!body.is_empty());
        assert!(body.iter().all(|atom| atom.font == Font::ui(theme.font_size)));
        // 连续管道行但第二行不是分隔行，仍按普通行显示源码。
        let plain = "| a |\n| b |";
        let layout = editor_layout(plain, Selection::at(0), None, 400.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), plain);
        // 非结束管道行不构成表格。
        let malformed = "| a\n| --- |";
        let layout = editor_layout(malformed, Selection::at(malformed.len()), None, 400.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), malformed);
    }

    #[test]
    fn table_columns_follow_separator_alignment_and_content_widths() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "| 左 | 中 | 右 |\n| :--- | :---: | ---: |\n| A | BB | CCC |\n尾";
        let layout = editor_layout(draft, Selection::at(draft.len()), None, 600.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), "左 中 右\nA BB CCC\n尾");
        let bold = Font::ui(theme.font_size).bold();
        let body = Font::ui(theme.font_size);
        let pad = theme.font_size * 0.6;
        let c0 = fonts.measure(bold, "左").max(fonts.measure(body, "A")) + 2.0 * pad;
        let c1 = fonts.measure(bold, "中").max(fonts.measure(body, "BB")) + 2.0 * pad;
        let c2 = fonts.measure(bold, "右").max(fonts.measure(body, "CCC")) + 2.0 * pad;
        let x = |text: &str| {
            let start = draft.find(text).unwrap();
            let end = start + text.len();
            layout
                .atoms
                .iter()
                .filter(|atom| atom.src.start >= start && atom.src.end <= end)
                .map(|atom| atom.x)
                .fold(f32::INFINITY, f32::min)
        };
        let bb_width = fonts.measure(body, "BB");
        let ccc_width = fonts.measure(body, "CCC");
        assert!((x("A") - pad).abs() < 0.5, "左对齐列起点错误");
        assert!((x("BB") - (c0 + (c1 - bb_width) / 2.0)).abs() < 0.5, "居中列位置错误");
        assert!((x("CCC") - (c0 + c1 + c2 - pad - ccc_width)).abs() < 0.5, "右对齐列位置错误");
        assert!((x("中") - (c0 + (c1 - fonts.measure(bold, "中")) / 2.0)).abs() < 0.5, "表头也应遵守列对齐");
    }

    #[test]
    fn table_with_mismatched_columns_or_overwide_falls_back_to_source() {
        let fonts = fonts();
        let theme = Theme::light();
        let mismatch = "| 名称 | 数量 |\n| --- | --- |\n| 苹果 |\n尾";
        let layout = editor_layout(mismatch, Selection::at(mismatch.len()), None, 400.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), mismatch, "列数不一致应按源码显示");
        let wide = "| 名称 | 数量 |\n| --- | --- |\n| 苹果 | 12 |\n尾";
        let layout = editor_layout(wide, Selection::at(wide.len()), None, 20.0, &theme, &fonts);
        assert_eq!(rendered_text(&layout), wide, "超宽表格应整块退回源码");
    }

    #[test]
    fn table_visual_rows_allow_vertical_navigation_from_above_and_below() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "首\n| A | B |\n| --- | --- |\n| 1 | 2 |\n尾";
        let layout = editor_layout(draft, Selection::at(draft.len()), None, 400.0, &theme, &fonts);
        assert_eq!(layout.rows, 4, "表格渲染态隐藏分隔行，只占表头和数据两行");
        let (above_row, above_x) = layout.point(0, &fonts);
        assert_eq!(above_row, 0);
        let down = layout.offset_at(1, above_x, draft, &fonts);
        let header_start = draft.find("| A | B |").unwrap();
        assert!(down >= header_start && down <= header_start + "| A | B |".len());
        let (below_row, below_x) = layout.point(draft.len(), &fonts);
        assert_eq!(below_row, 3);
        let up = layout.offset_at(2, below_x, draft, &fonts);
        let data_start = draft.find("| 1 | 2 |").unwrap();
        assert!(up >= data_start && up <= data_start + "| 1 | 2 |".len());
    }

    #[test]
    fn table_shows_all_source_when_caret_or_selection_enters_any_line() {
        let fonts = fonts();
        let theme = Theme::light();
        let draft = "| 名称 | 数量 |\n| --- | --- |\n| 苹果 | 12 |\n尾";
        let caret = editor_layout(draft, Selection::at(2), None, 400.0, &theme, &fonts);
        assert_eq!(rendered_text(&caret), draft, "光标在表头时整张表显示源码");
        let start = draft.find("苹果").unwrap();
        let selected = editor_layout(
            draft,
            Selection { anchor: start, caret: start + "苹果".len() },
            None,
            400.0,
            &theme,
            &fonts,
        );
        assert_eq!(rendered_text(&selected), draft, "选区落在表格行时整张表显示源码");
    }

    #[test]
    fn layout_cache_reuses_output_and_invalidates_on_draft_selection_theme_and_width() {
        let fonts = fonts();
        let light = Theme::light();
        let dark = Theme::dark();
        let draft = "`代码` 与 **粗体**\n尾";
        let selection = Selection::at(draft.len());
        let mut cache = LayoutCache::default();
        let first = cache.layout(draft, selection, None, 400.0, &light, &fonts);
        let second = cache.layout(draft, selection, None, 400.0, &light, &fonts);
        assert_eq!(&*first, &*second, "同草稿同选区重复布局应命中缓存且结果一致");
        assert_eq!(
            &*first,
            &editor_layout(draft, selection, None, 400.0, &light, &fonts),
            "缓存命中不得改变布局输出"
        );
        let active = cache.layout(draft, Selection::at(0), None, 400.0, &light, &fonts);
        assert_ne!(&*active, &*first);
        assert!(rendered_text(&active).starts_with("`代码` 与 **粗体**"));
        let edited = "`代码` 与 **粗体**\n新尾";
        let changed = cache.layout(edited, Selection::at(edited.len()), None, 400.0, &light, &fonts);
        assert_eq!(rendered_text(&changed), "代码 与 粗体\n新尾", "改动草稿应立即反映新内容");
        let dark_layout = cache.layout(draft, selection, None, 400.0, &dark, &fonts);
        assert_ne!(dark_layout.atoms[0].bg, first.atoms[0].bg, "切换主题后行内代码配色应变化");
        let wide_draft = "abcdefghijklmnopqrstuvwxyz";
        let wide = cache.layout(wide_draft, Selection::at(wide_draft.len()), None, 400.0, &light, &fonts);
        let narrow = cache.layout(wide_draft, Selection::at(wide_draft.len()), None, 40.0, &light, &fonts);
        assert!(narrow.rows > wide.rows, "宽度变化应触发重新换行度量");
        assert_eq!(
            &*narrow,
            &editor_layout(wide_draft, Selection::at(wide_draft.len()), None, 40.0, &light, &fonts)
        );
        for i in 0..12 {
            let draft = format!("草稿 {i}");
            cache.layout(&draft, Selection::at(draft.len()), None, 400.0, &light, &fonts);
        }
        assert!(cache.docs.len() <= CACHE_ENTRIES && cache.layouts.len() <= CACHE_ENTRIES);
    }


    #[test]
    fn find_matches_is_case_insensitive_and_respects_char_boundaries() {
        let draft = "Alpha alpha ALPHA β大小写";
        let hits = find_matches(draft, "alpha");
        assert_eq!(hits.len(), 3);
        let texts: Vec<&str> = hits.iter().map(|range| &draft[range.clone()]).collect();
        assert_eq!(texts, ["Alpha", "alpha", "ALPHA"]);
        assert!(hits.iter().all(|range| draft.is_char_boundary(range.start) && draft.is_char_boundary(range.end)));
        let chinese = find_matches("中文测试中文", "中文");
        assert_eq!(chinese, vec![0..6, 12..18]);
        assert!(find_matches("中文 测试", "文测").is_empty());
        assert_eq!(find_matches("中文测试", "文测"), vec![3..9], "相邻汉字命中范围必须落在字符边界上");
        assert!(find_matches("abc", "").is_empty());
        assert!(find_matches("abc", "zz").is_empty());
    }

    #[test]
    fn find_step_wraps_and_moves_selection_to_current_match() {
        let mut editor = Editor::default();
        let draft = "one two one ONE";
        editor.open_find(false);
        editor.find_query_mut().push_str("one");
        editor.find_query_edited(draft);
        assert_eq!(editor.find_summary(draft), (1, 3, false));
        assert_eq!(editor.selection(), Selection { anchor: 0, caret: 3 });
        editor.find_step(draft, true);
        assert_eq!(editor.find_summary(draft), (2, 3, false));
        assert_eq!(editor.selection(), Selection { anchor: 8, caret: 11 });
        editor.find_step(draft, true);
        assert_eq!(editor.find_summary(draft), (3, 3, false));
        assert_eq!(editor.selection(), Selection { anchor: 12, caret: 15 });
        editor.find_step(draft, true);
        assert_eq!(editor.find_summary(draft), (1, 3, false), "末尾下一个应回到首命中");
        assert_eq!(editor.selection(), Selection { anchor: 0, caret: 3 });
        editor.find_step(draft, false);
        assert_eq!(editor.find_summary(draft), (3, 3, false), "首命中的上一个应回到末命中");
        assert_eq!(editor.selection(), Selection { anchor: 12, caret: 15 });
    }

    #[test]
    fn replace_current_advances_and_replace_all_undoes_in_one_step() {
        let mut editor = Editor::default();
        let mut draft = "foo foo foo".to_owned();
        editor.open_find(true);
        editor.find_query_mut().push_str("foo");
        editor.replace_query_mut().push_str("bar");
        editor.find_query_edited(&draft);
        assert!(editor.replace_current(&mut draft));
        assert_eq!(draft, "bar foo foo");
        assert_eq!(editor.find_summary(&draft), (1, 2, false));
        assert_eq!(editor.selection(), Selection { anchor: 4, caret: 7 });
        assert!(editor.replace_current(&mut draft));
        assert_eq!(draft, "bar bar foo");
        assert!(editor.replace_current(&mut draft));
        assert_eq!(draft, "bar bar bar");
        assert_eq!(editor.find_summary(&draft), (0, 0, true));

        let mut editor = Editor::default();
        let mut draft = String::new();
        assert!(editor.insert(&mut draft, "a x a x a", EditKind::Other));
        editor.open_find(true);
        editor.find_query_mut().push_str("a");
        editor.replace_query_mut().push_str("b");
        editor.find_query_edited(&draft);
        assert!(editor.replace_all(&mut draft));
        assert_eq!(draft, "b x b x b");
        assert_eq!(editor.find_summary(&draft), (0, 0, true));
        assert!(editor.find_undo(&mut draft));
        assert_eq!(draft, "a x a x a", "全部替换必须一次撤销恢复");
        assert_eq!(editor.find_summary(&draft), (1, 3, false));
        assert!(editor.find_undo(&mut draft));
        assert_eq!(draft, "", "替换撤销不能破坏替换前的其他撤销步骤");
        assert!(editor.find_redo(&mut draft));
        assert_eq!(draft, "a x a x a");
    }

    #[test]
    fn empty_query_disables_replace_and_no_results_leaves_selection() {
        let mut editor = Editor::default();
        let mut draft = "abc".to_owned();
        editor.selection = Selection::at(2);
        editor.open_find(true);
        editor.find_query_mut().push_str("zz");
        editor.find_query_edited(&draft);
        assert_eq!(editor.find_summary(&draft), (0, 0, true));
        assert_eq!(editor.selection(), Selection::at(2), "无命中不应改变选区");
        assert!(!editor.replace_current(&mut draft));
        assert!(!editor.replace_all(&mut draft));
        editor.find_query_mut().clear();
        editor.find_query_edited(&draft);
        assert_eq!(editor.find_summary(&draft), (0, 0, false));
        assert!(!editor.replace_current(&mut draft));
        assert!(!editor.replace_all(&mut draft));
        assert_eq!(draft, "abc");
    }

    #[test]
    fn expanded_row_count_grows_with_window_and_leaves_room_for_find_bars() {
        let mut editor = Editor::default();
        assert_eq!(editor.max_rows(20.0, 900.0), MAX_ROWS);
        editor.toggle_expanded();
        let expanded = editor.max_rows(20.0, 900.0);
        assert!(expanded > MAX_ROWS, "展开后应放开行数上限: {expanded}");
        assert!(editor.max_rows(20.0, 1200.0) > expanded, "窗口越高可见行越多");
        editor.open_find(false);
        let with_find = editor.max_rows(20.0, 900.0);
        assert!(with_find < expanded, "查找条占高后编辑器行数应减少");
        editor.toggle_replace();
        assert!(editor.max_rows(20.0, 900.0) < with_find, "替换条再占一行");
        editor.close_find();
        editor.toggle_expanded();
        assert_eq!(editor.max_rows(20.0, 900.0), MAX_ROWS, "收起恢复 6 行上限");
    }

    #[test]
    fn history_recall_walks_entries_restores_draft_and_stops_on_typing() {
        let mut editor = Editor::default();
        let entries: Vec<String> = vec!["第一问".to_owned(), "第二问".to_owned()];
        let mut draft = "草稿原文".to_owned();
        editor.selection = Selection::at(0);
        assert!(editor.recall_step(&entries, true, &mut draft));
        assert_eq!(draft, "第二问");
        assert_eq!(editor.selection, Selection::at(0));
        assert!(editor.recall_step(&entries, true, &mut draft));
        assert_eq!(draft, "第一问");
        assert!(!editor.recall_step(&entries, true, &mut draft), "越过最旧一条保持不动");
        assert_eq!(draft, "第一问");
        assert!(editor.recall_step(&entries, false, &mut draft));
        assert_eq!(draft, "第二问");
        assert!(editor.recall_step(&entries, false, &mut draft));
        assert_eq!(draft, "草稿原文");
        assert_eq!(editor.selection, Selection::at(0));
        assert!(!editor.recall_step(&entries, false, &mut draft), "未浏览时向下不回溯");
        assert!(!editor.recall_step(&[], true, &mut draft));

        assert!(editor.recall_step(&entries, true, &mut draft));
        assert!(editor.insert(&mut draft, "改", EditKind::Typing));
        assert!(editor.recall.is_none(), "一旦编辑就结束历史浏览");
        assert_eq!(draft, "改第二问");
    }

    #[test]
    fn auto_pair_inserts_pairs_skips_matched_closers_and_wraps_selection() {
        let mut editor = Editor::default();
        let mut draft = String::new();
        assert!(editor.insert(&mut draft, "(", EditKind::Typing));
        assert_eq!(draft, "()");
        assert_eq!(editor.selection, Selection::at(1));
        assert!(editor.insert(&mut draft, ")", EditKind::Typing));
        assert_eq!(draft, "()", "已配对闭合键只移光标");
        assert_eq!(editor.selection, Selection::at(2));
        assert!(editor.insert(&mut draft, "[", EditKind::Typing));
        assert_eq!(draft, "()[]");
        assert_eq!(editor.selection, Selection::at(3));
        assert!(editor.insert(&mut draft, "]", EditKind::Typing));
        assert_eq!(draft, "()[]");
        assert_eq!(editor.selection, Selection::at(4));

        for (open, close, expected) in [
            ("{", "}", "{}"),
            ("\"", "\"", "\"\""),
            ("'", "'", "''"),
            ("$", "$", "$$"),
            ("「", "」", "「」"),
            ("『", "』", "『』"),
            ("（", "）", "（）"),
            ("【", "】", "【】"),
            ("《", "》", "《》"),
        ] {
            let mut editor = Editor::default();
            let mut draft = String::new();
            assert!(editor.insert(&mut draft, open, EditKind::Typing), "{open}");
            assert_eq!(draft, expected, "{open}");
            assert_eq!(editor.selection, Selection::at(open.len()));
            assert!(editor.insert(&mut draft, close, EditKind::Typing), "{close}");
            assert_eq!(draft, expected, "闭合键 {close} 已匹配时不得重复插入");
            assert_eq!(editor.selection, Selection::at(open.len() + close.len()));
        }

        // 选中文本时用配对符号包围，保留选区而不是覆盖。
        let mut editor = Editor::default();
        let mut draft = "hello".to_owned();
        editor.selection = Selection { anchor: 0, caret: 5 };
        assert!(editor.insert(&mut draft, "(", EditKind::Typing));
        assert_eq!(draft, "(hello)");
        assert_eq!(editor.selection, Selection { anchor: 1, caret: 6 });
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "hello");

        // 连续输入与补全合并为一步撤销；粘贴不改写。
        let mut editor = Editor::default();
        let mut draft = String::new();
        assert!(editor.insert(&mut draft, "a", EditKind::Typing));
        assert!(editor.insert(&mut draft, "(", EditKind::Typing));
        assert_eq!(draft, "a()");
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "", "补全与连续输入应合并为一步撤销");
        assert!(editor.insert(&mut draft, "(x", EditKind::Other));
        assert_eq!(draft, "(x");
    }

    // 换行编辑的纯函数形式：返回应用后的草稿与光标位置。
    fn newline(draft: &str, at: usize) -> (String, usize) {
        let (range, text) = newline_edit(draft, &(at..at));
        let mut out = draft.to_owned();
        out.replace_range(range.clone(), &text);
        (out, range.start + text.len())
    }

    #[test]
    fn newline_continues_list_markers_and_exits_an_empty_item() {
        for (source, expected) in [
            ("- 事项", "- 事项\n- "),
            ("* 星号", "* 星号\n* "),
            ("+ 加号", "+ 加号\n+ "),
            ("1. 第一", "1. 第一\n2. "),
            ("9) 第九", "9) 第九\n10) "),
            ("  - 缩进项", "  - 缩进项\n  - "),
            ("- [x] 已完成", "- [x] 已完成\n- [ ] "),
        ] {
            let (out, caret) = newline(source, source.len());
            assert_eq!(out, expected, "{source}");
            assert_eq!(caret, expected.len(), "{source}");
        }
        // 行中回车在光标处另起一项。
        let (out, caret) = newline("- 项\n尾", 5);
        assert_eq!(out, "- 项\n- \n尾");
        assert_eq!(caret, 8);
        // 空列表项回车删掉标记并退出列表。
        let (out, caret) = newline("前言\n- ", 9);
        assert_eq!(out, "前言\n");
        assert_eq!(caret, 7);
        let (out, _) = newline("- [ ] ", 6);
        assert_eq!(out, "");
        // 普通段落与标题不续写标记。
        assert_eq!(newline("正文", 6), ("正文\n".to_owned(), 7));
        assert_eq!(newline("# 标题", 8), ("# 标题\n".to_owned(), 9));
    }

    #[test]
    fn newline_continues_quotes_and_exits_an_empty_quote() {
        for (source, expected) in [
            ("> 引用", "> 引用\n> "),
            ("  > 缩进引用", "  > 缩进引用\n  > "),
            (">无空格", ">无空格\n> "),
        ] {
            let (out, caret) = newline(source, source.len());
            assert_eq!(out, expected, "{source}");
            assert_eq!(caret, expected.len(), "{source}");
        }
        let (out, caret) = newline("> 引用\n>", 10);
        assert_eq!(out, "> 引用\n");
        assert_eq!(caret, 9);
        let (out, _) = newline("> ", 2);
        assert_eq!(out, "");
    }

    #[test]
    fn newline_keeps_fence_indent_and_closes_an_empty_fence_line() {
        let draft = "```rust\n    let a = 1;";
        let (out, caret) = newline(draft, draft.len());
        assert_eq!(out, "```rust\n    let a = 1;\n    ", "围栏内回车继承行首缩进");
        assert_eq!(caret, out.len());
        let draft = "```\nx\n\n尾";
        let (out, caret) = newline(draft, 6);
        assert_eq!(out, "```\nx\n```\n\n尾", "空围栏行回车补闭合围栏并留下空行");
        assert_eq!(caret, "```\nx\n```\n".len());
        assert!(
            matches!(classify_lines(&out).last().map(|spec| spec.kind), Some(LineKind::Normal)),
            "闭合后围栏外恢复普通行"
        );
    }

    #[test]
    fn typing_newline_and_tab_join_one_undo_step() {
        let mut editor = Editor::default();
        let mut draft = "前".to_owned();
        editor.selection = Selection::at(draft.len());
        assert!(editor.insert(&mut draft, "后", EditKind::Typing));
        let (range, text) = newline_edit(&draft, &(draft.len()..draft.len()));
        assert!(editor.splice(&mut draft, range, &text, true));
        assert_eq!(draft, "前后\n");
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "前", "回车与前面的连续输入合并为一步撤销");

        let mut editor = Editor::default();
        let mut draft = "- 项".to_owned();
        editor.selection = Selection::at(draft.len());
        let (range, text) = newline_edit(&draft, &(draft.len()..draft.len()));
        assert!(editor.splice(&mut draft, range, &text, true));
        assert_eq!(draft, "- 项\n- ");
        assert!(editor.insert(&mut draft, "新", EditKind::Typing));
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "- 项", "列表续写与随后的打字同属一步撤销");
    }

    #[test]
    fn paste_aligns_multiline_text_to_the_line_prefix_and_stays_one_undo_step() {
        let mut editor = Editor::default();
        let mut draft = "- 事项".to_owned();
        editor.selection = Selection::at(draft.len());
        assert!(editor.paste(&mut draft, "第一行\n  第二行\n\n第三行"));
        assert_eq!(draft, "- 事项第一行\n-   第二行\n\n- 第三行", "后续行对齐列表标记并保留行内缩进");
        assert_eq!(editor.selection, Selection::at(draft.len()), "粘贴后光标落在文本末尾");
        assert!(editor.undo(&mut draft));
        assert_eq!(draft, "- 事项", "多行粘贴是一步撤销");
        // 单行粘贴原样插入，不触发自动配对。
        assert!(editor.paste(&mut draft, "("));
        assert_eq!(draft, "- 事项(");

        let mut editor = Editor::default();
        let mut draft = "> 引用".to_owned();
        editor.selection = Selection::at(draft.len());
        assert!(editor.paste(&mut draft, "甲\n乙"));
        assert_eq!(draft, "> 引用甲\n> 乙");

        let mut editor = Editor::default();
        let mut draft = "```\n    x".to_owned();
        editor.selection = Selection::at(draft.len());
        assert!(editor.paste(&mut draft, "a\nb"));
        assert_eq!(draft, "```\n    xa\n    b", "围栏内按行首缩进对齐");
    }

    struct TabProbe {
        editor: Editor,
        draft: String,
        focused: bool,
        focused_once: bool,
    }

    impl cpui::App for TabProbe {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let result = self.editor.show(ui, &mut self.draft, "占位", (0, None, false), Vec::new);
            self.focused = result.response.focused();
            if !self.focused_once {
                self.focused_once = true;
                ui.focus(&result.response);
            }
            // 相邻的可聚焦控件：Tab 的焦点移动若生效就会落到它上面。
            let _ = ui.button("相邻按钮");
        }
    }

    fn drive_tab(draft: &str, selection: Selection, keys: &[(Key, bool)]) -> (String, Selection, bool) {
        let mut ctx = cpui::Context::new(Theme::light());
        let mut target = cpui::Offscreen::new(600.0, 320.0, 1.0).unwrap();
        let mut app = TabProbe {
            editor: Editor::default(),
            draft: draft.to_owned(),
            focused: false,
            focused_once: false,
        };
        ctx.frame(&mut target, &mut app);
        app.editor.selection = selection;
        ctx.frame(&mut target, &mut app);
        for &(key, shift) in keys {
            ctx.input.shift = shift;
            ctx.input.push_key(key);
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            ctx.input.shift = false;
        }
        (app.draft, app.editor.selection, app.focused)
    }

    #[test]
    fn tab_walks_table_cells_and_indents_selected_lines() {
        let draft = "| 名称 | 数量 |\n| --- | --- |\n| 苹果 | 12 |";
        let name = draft.find("名称").unwrap();
        let quantity = draft.find("数量").unwrap();
        let apple = draft.find("苹果").unwrap();
        let cell = |start: usize, text: &str| Selection { anchor: start, caret: start + text.len() };
        let (out, selection, focused) = drive_tab(draft, cell(name, "名称"), &[(Key::Tab, false)]);
        assert_eq!(out, draft, "表格内 Tab 只移动选区");
        assert_eq!(selection, cell(quantity, "数量"));
        assert!(focused, "Tab 不得把焦点移出输入区");
        let (_, selection, _) = drive_tab(draft, cell(quantity, "数量"), &[(Key::Tab, false)]);
        assert_eq!(selection, cell(apple, "苹果"), "末列 Tab 到下一行首列");
        let (_, selection, _) = drive_tab(draft, cell(apple, "苹果"), &[(Key::Tab, true)]);
        assert_eq!(selection, cell(quantity, "数量"), "Shift+Tab 回到上一格");

        let (out, selection, focused) = drive_tab("abc", Selection::at(0), &[(Key::Tab, false)]);
        assert_eq!(out, "    abc", "普通行 Tab 插 4 空格");
        assert_eq!(selection, Selection::at(4));
        assert!(focused);
        let (out, selection, _) = drive_tab("    abc", Selection::at(7), &[(Key::Tab, true)]);
        assert_eq!(out, "abc", "Shift+Tab 取消一级缩进");
        assert_eq!(selection, Selection::at(3));
        let (out, _, _) = drive_tab("a\nb", Selection { anchor: 0, caret: 3 }, &[(Key::Tab, false)]);
        assert_eq!(out, "    a\n    b", "选区跨行时缩进全部行");
        let (out, _, _) = drive_tab("    a\n    b", Selection { anchor: 0, caret: 11 }, &[(Key::Tab, true)]);
        assert_eq!(out, "a\nb", "Shift+Tab 取消全部行缩进");
    }
}
