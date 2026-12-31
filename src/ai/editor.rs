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
const ROW_GAP: f32 = 4.0;
const UNDO_LIMIT: usize = 100;
const QUOTE_INDENT: f32 = 15.0;
const QUOTE_BAR: f32 = 3.0;
const CODE_INDENT: f32 = 9.0;

/// 编辑器会处理的编辑键，与 cpui 文本输入框的编辑键集合一致（不含 Escape）。
const EDIT_KEYS: [Key; 16] = [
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
    caret: Option<Caret>,
    placeholder: Option<String>,
    body_font: Font,
    ascent: f32,
    line_height: f32,
    row_height: f32,
    code_bg: Color,
    divider_color: Color,
    selection_color: Color,
    preedit_color: Color,
    caret_color: Color,
    placeholder_color: Color,
}

#[derive(Clone)]
struct Snapshot {
    text: String,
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
    scroll_row: usize,
    focused: bool,
    preedit_seen: (String, Option<Range<usize>>),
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
        self.scroll_row = 0;
        self.focused = false;
        self.preedit_seen = (String::new(), None);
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

    pub(super) fn show(
        &mut self,
        ui: &mut Ui<'_>,
        draft: &mut String,
        placeholder: &str,
        identity: (usize, Option<usize>, bool),
    ) -> EditorResult {
        if self.identity != Some(identity) {
            self.reset(draft, identity);
        } else if self.seen != *draft {
            self.sync_external(draft);
        }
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
        let shown_before = layout.rows.clamp(1, MAX_ROWS);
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
                let kind = if pasted { EditKind::Other } else { EditKind::Typing };
                if self.insert(draft, &typed, kind) {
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
                    let edit = self.apply_key(ui, draft, key, shift, shift_enter, &layout);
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
        let shown = layout.rows.clamp(1, MAX_ROWS);
        let max_scroll = layout.rows.saturating_sub(shown);
        let caret_point = if focused {
            let point = if !preedit.is_empty() {
                preedit_point_in(ui, &layout, &preedit, preedit_cursor.clone())
                    .unwrap_or_else(|| point_in(ui, &layout, self.selection.caret))
            } else {
                point_in(ui, &layout, self.selection.caret)
            };
            Some(point)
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
        let height_final = layout.row_height * shown as f32;
        let selection_rects = if preedit.is_empty() {
            selection_rects(&layout, self.selection, ui.font_system())
        } else {
            Vec::new()
        };
        let caret = caret_point.map(|(row, x)| Caret { row, x });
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
            caret,
            placeholder: placeholder_model,
            body_font,
            ascent,
            line_height,
            row_height,
            code_bg: code_background(&theme),
            divider_color: theme.border_strong,
            selection_color: theme.selection,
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
                if shift_enter && self.insert(draft, "\n", EditKind::Other) {
                    edit.text = true;
                }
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
    }

    fn insert(&mut self, draft: &mut String, text: &str, kind: EditKind) -> bool {
        if text.is_empty() {
            return false;
        }
        let range = self.selection.range();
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
        for item in &paint.selections {
            if !row_visible(item.row) {
                continue;
            }
            let y = text_top(item.row);
            let x = rect.x + item.x;
            let right = (rect.x + rect.w).min(x + item.w);
            if right > x {
                frame.rect(Rect::new(x, y, right - x, paint.line_height), paint.selection_color);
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


}
