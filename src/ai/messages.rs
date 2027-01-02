//! 消息阅读区。用户消息靠右，Agent 回答保持无大框正文；历史轮次只读。
pub(super) mod diff;
pub(super) mod markdown;

use super::{PROVIDERS, Turn, agent_icon, empty_hint, pictures};
use cpui::{Align, Font, IconName as Icon, Rect, Side, Sizing, Ui, accesskit::Role};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

const VIEWER_DIALOG: &str = "image-viewer";
const VIEWER_STATE: &str = "image-viewer-state";
const VIEWER_MIN_ZOOM: f32 = 0.25;
const VIEWER_MAX_ZOOM: f32 = 4.0;
const VIEWER_ZOOM_STEP: f32 = 1.25;

/// 查看器本地状态。放在 `ui.local` 里按会话键存放，切会话即丢弃，不保留旧图片。
struct ImageViewer {
    turn: usize,
    cwd: String,
    // 打开时按一次当前轮正文解析出的本地图片列表，绘制与导航都复用。
    images: Vec<markdown::ViewerImage>,
    index: usize,
    // `None` 表示自动适合窗口；离开窗口尺寸变化时保持贴合。
    zoom: Option<f32>,
}

fn viewer_clamp_zoom(zoom: f32) -> f32 {
    if !zoom.is_finite() {
        return 1.0;
    }
    zoom.clamp(VIEWER_MIN_ZOOM, VIEWER_MAX_ZOOM)
}

fn viewer_fit_zoom(image: (u32, u32), viewport: (f32, f32)) -> f32 {
    let (width, height) = (image.0.max(1) as f32, image.1.max(1) as f32);
    let (viewport_width, viewport_height) = (viewport.0.max(1.0), viewport.1.max(1.0));
    viewer_clamp_zoom((viewport_width / width).min(viewport_height / height))
}

fn viewer_step_zoom(zoom: f32, zoom_in: bool) -> f32 {
    let zoom = viewer_clamp_zoom(zoom);
    let next = if zoom_in {
        zoom * VIEWER_ZOOM_STEP
    } else {
        zoom / VIEWER_ZOOM_STEP
    };
    viewer_clamp_zoom(next)
}

fn viewer_can_zoom(zoom: f32, zoom_in: bool) -> bool {
    let zoom = viewer_clamp_zoom(zoom);
    if zoom_in {
        zoom < VIEWER_MAX_ZOOM - 1e-4
    } else {
        zoom > VIEWER_MIN_ZOOM + 1e-4
    }
}

#[derive(Clone, Copy)]
struct FollowContent {
    turns: usize,
    answer: usize,
    records: usize,
    error: bool,
}

// 当前查找命中落在代码块时的位置与块闭合状态；只在状态变化那一帧展开、翻页并定位一次。
#[derive(Clone, Copy, PartialEq, Eq)]
struct ActiveCode {
    turn: usize,
    answer: bool,
    at: usize,
    closed: bool,
}

#[derive(Default)]
pub(super) struct View {
    collapsed: HashSet<usize>,
    expanded_questions: HashSet<usize>,
    expanded_files: HashSet<(usize, String)>,
    // 同一轮提问和回答都可能有多段代码，按方向和开围栏位置分别记忆；只存手动覆盖值。
    code_folds: HashMap<(usize, bool, usize), bool>,
    // 超长代码块的当前页；与 `code_folds` 同键，只存内存、不进持久化。
    code_pages: HashMap<(usize, bool, usize), usize>,
    // 只记手动切换过的分组，未操作的轮次跟随当前显示偏好。
    details: HashMap<(usize, &'static str), bool>,
    // 代码块软换行开关，键与 code_folds 一致。
    code_wraps: HashSet<(usize, bool, usize)>,
    // 正文解析与代码分词缓存；键含内容哈希与字号等排版条件，跨帧复用。
    typeset: markdown::Typeset,
    // 最近一次点击复制的代码块，短暂显示「已复制」对勾反馈。
    copied_code: Option<(usize, bool, usize)>,
    // 代码块展开/收起后内容高度变化，冻结滚动位置两帧避免粘底自动跳走。
    scroll_hold: u8,
    // 是否已完成过布局；手动档只在首帧请求末尾，避免后续重复抢滚动。
    laid_out: bool,
    // 「始终跟随」上次看到的内容基线：轮数、末轮回答字节数、记录条数和有效错误。
    follow: Option<FollowContent>,
    /// 父模块在发送新请求前 take，避免消息区自行改变历史。
    pub(super) retry: Option<usize>,
    /// 用户点「从此处分支」的轮次，由父模块创建独立会话。
    pub(super) branch_from: Option<usize>,
    /// 用户点「在终端运行」的代码块正文，由父模块 take 后送进终端面板。
    run_code: Option<String>,
    /// 用户点右侧大纲轨道跳转的轮次下标；`show` 在同一帧末尾记录，下一帧滚过去后清空。
    pub(super) run_jump: Option<usize>,
    /// 父模块传入的当前可见轮次，只用于大纲轨道高亮。
    pub(super) active_turn: Option<usize>,
    // 上一次滚动到的查找命中序号；与查询词一起判断是否换词，避免同一命中每帧抢滚动。
    scrolled_hit: Option<usize>,
    scrolled_query: Option<String>,
    active_code: Option<ActiveCode>,
}

impl View {
    pub(super) fn take_run_code(&mut self) -> Option<String> {
        self.run_code.take()
    }
}

/// 会话内查找状态：查询词与当前命中在 `find_hits` 结果里的序号。
pub(super) struct Find<'a> {
    pub query: &'a str,
    pub active: usize,
    pub hits: Option<&'a [usize]>,
}

/// 大小写不敏感的全部命中，返回原文字节区间；命中互不重叠，不跨字段。
fn find_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() || text.is_empty() {
        return Vec::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    // 逐字符小写化后与原文一一对应；小写化展开成多个字符的位置不参与匹配，避免错位。
    let folded: Vec<Option<char>> = chars
        .iter()
        .map(|(_, c)| {
            let mut lower = c.to_lowercase();
            match (lower.next(), lower.next()) {
                (Some(one), None) => Some(one),
                _ => None,
            }
        })
        .collect();
    let mut ranges = Vec::new();
    let mut i = 0;
    while i + needle.len() <= chars.len() {
        let end = chars.get(i + needle.len()).map_or(text.len(), |(at, _)| *at);
        let hit = (0..needle.len()).all(|k| folded[i + k] == Some(needle[k]))
            // 命中不跨行：要跨换行才能拼出的词不算，避免把两行拼成一处高亮。
            && !text[chars[i].0..end].contains('\n');
        if hit {
            ranges.push((chars[i].0, end));
            i += needle.len();
        } else {
            i += 1;
        }
    }
    ranges
}

/// 每个命中所属的轮次下标，按提问在前、回答在后的文档顺序展开；同一轮多处命中就重复出现。
pub(super) fn find_hits(turns: &[Turn], query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (i, turn) in turns.iter().enumerate() {
        let count = find_ranges(&turn.question, query).len() + find_ranges(&turn.answer, query).len();
        for _ in 0..count {
            hits.push(i);
        }
    }
    hits
}

/// 一轮里的命中区间，`base` 是该轮首个命中在全文里的全局序号，用来判断哪个是当前命中。
fn find_marks(text: &str, query: &str, base: usize, active: usize) -> Vec<markdown::Mark> {
    find_ranges(text, query)
        .into_iter()
        .enumerate()
        .map(|(n, (start, end))| (start, end, base + n == active))
        .collect()
}

/// 会话大纲：每轮一项，标题取提问首行去标记后的前 40 字，无标题时按轮次编号。
pub(super) fn outline(turns: &[Turn]) -> Vec<(usize, String)> {
    turns
        .iter()
        .enumerate()
        .map(|(i, turn)| {
            let title = outline_title(&turn.question);
            (i, if title.is_empty() { format!("第 {} 轮", i + 1) } else { title })
        })
        .collect()
}

fn outline_title(question: &str) -> String {
    let line = question.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
    // 行首标记：标题洞、引用、列表符号与「1. 」之类的有序列表编号。
    let mut rest = line.trim();
    loop {
        let next = rest.trim_start();
        let stripped = next
            .strip_prefix('#')
            .or_else(|| next.strip_prefix('>'))
            .or_else(|| next.strip_prefix('-'))
            .or_else(|| next.strip_prefix('*'))
            .or_else(|| next.strip_prefix('+'))
            .or_else(|| ordered_marker(next));
        match stripped {
            Some(text) => rest = text,
            None => break,
        }
    }
    let mut title = String::new();
    for c in rest.chars() {
        if matches!(c, '`' | '*' | '_' | '~' | '[' | ']') {
            continue;
        }
        title.push(c);
        if title.chars().count() >= 40 {
            title.push('…');
            break;
        }
    }
    title.trim().to_owned()
}

fn question_prefix(question: &str, limit: usize) -> String {
    let mut visible: String = question.chars().take(limit).collect();
    if question.chars().count() > limit {
        visible.push('…');
    }
    visible
}

/// 有序列表编号「12. 」或「3) 」，返回编号之后的正文。
fn ordered_marker(text: &str) -> Option<&str> {
    let digits = text.len() - text.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let rest = &text[digits..];
    rest.strip_prefix('.').or_else(|| rest.strip_prefix(')'))
}

/// 整段会话的纯文本副本：按「我」「Agent」分段，去掉 Markdown 语法标记，只保留可见正文。
fn transcript_plain_text(turns: &[Turn]) -> String {
    let mut blocks = Vec::new();
    for turn in turns {
        for (label, text) in [("我", turn.question.as_str()), ("Agent", turn.answer.as_str())] {
            let text = markdown_to_plain(text);
            // 只去掉首尾空行，保留代码首行缩进。
            let text = text.trim_matches(['\r', '\n']);
            if !text.trim().is_empty() {
                blocks.push(format!("{label}：\n{text}"));
            }
        }
    }
    blocks.join("\n\n")
}

/// 围栏代码保留原文，围栏外按渲染同一份 `parse_prose` 结果去标记后拼接。
fn markdown_to_plain(text: &str) -> String {
    let mut chunks: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(block) = next_block(rest) {
        let before = markdown::plain(block.before);
        if !before.is_empty() {
            chunks.push(before);
        }
        let code = block.code.trim_end_matches(['\r', '\n']);
        if !code.is_empty() {
            chunks.push(code.to_owned());
        }
        rest = &rest[block.consumed..];
    }
    let tail = markdown::plain(rest);
    if !tail.is_empty() {
        chunks.push(tail);
    }
    chunks.join("\n\n")
}

impl Turn {
    fn groups(&self, defaults: super::Expand) -> [(&'static str, &[String], bool); 4] {
        [
            ("运行记录", &self.steps, defaults.steps),
            ("思考阶段", &self.thinking, defaults.summary),
            ("思考摘要", &self.summaries, defaults.summary),
            ("工具调用", &self.tools, defaults.tools),
        ]
    }
}

impl View {
    /// 返回是否需把焦点交给输入框。只有用户点击重新编辑才写回空草稿。
    pub(super) fn show(
        &mut self,
        ui: &mut Ui<'_>,
        turns: &[Turn],
        draft: &mut String,
        pictures: &mut pictures::Pictures,
        thumbs: &mut pictures::Thumbs,
        db: &rusqlite::Connection,
        defaults: super::Expand,
        activity: Option<&str>,
        cwd: &str,
        find: Option<&Find>,
    ) -> bool {
        // 查看器状态挂在会话键下的 CPUI local 里；离开当前会话或 cwd 变化后不保留旧图片。
        let mut viewer = ui.local_mut(
            VIEWER_STATE,
            || None::<ImageViewer>,
            |slot: &mut Option<ImageViewer>| slot.take(),
        );
        let mut stale_viewer = viewer.as_ref().is_some_and(|viewer| viewer.cwd != cwd);
        if stale_viewer {
            viewer = None;
        }
        // 图片按会话 cwd 解析相对路径；缓存在 typeset 里，每帧只写一次基准目录。
        markdown::set_image_base(&mut self.typeset, cwd);
        if turns.is_empty() {
            if viewer.is_some() {
                viewer = None;
                stale_viewer = true;
            }
            if stale_viewer {
                ui.close_dialog(VIEWER_DIALOG);
            }
            ui.local_mut(VIEWER_STATE, || None::<ImageViewer>, |last| *last = viewer);
            empty_hint(ui, "该对话还没有消息", "可以直接在下方输入问题继续。");
            return false;
        }
        if stale_viewer {
            ui.close_dialog(VIEWER_DIALOG);
        }
        // 「始终跟随」只按真实内容增长判断，展开代码、切换字号等布局变化不算新内容。
        let last = turns.last();
        let content = FollowContent {
            turns: turns.len(),
            answer: last.map_or(0, |turn| turn.answer.len()),
            records: last.map_or(0, |turn| {
                turn.steps.len()
                    + turn.thinking.len()
                    + turn.summaries.len()
                    + turn.tools.len()
                    + turn.changes.len()
            }),
            // 运行中错误卡片不显示，pending 占位错不算；live 结束仍非空时才算有效错误。
            error: activity.is_none() && last.is_some_and(|turn| !turn.error.is_empty()),
        };
        let content_grew = self.follow.replace(content).is_some_and(|prev| {
            content.turns > prev.turns
                || (content.turns == prev.turns
                    && (content.answer > prev.answer
                        || content.records > prev.records
                        || (content.error && !prev.error)))
        });
        // 查找命中随查找条出现；命中序号与 `find_hits` 同口径，每帧按需重算。
        let query = find.map(|find| find.query).filter(|query| !query.is_empty());
        let active = find.map_or(0, |find| find.active);
        let mut hit_base = 0usize;
        // 只有换词或命中序号变化才滚动；用户滚走或点大纲跳转后不再每帧抢回。
        let find_changed = query.is_some_and(|query| {
            self.scrolled_query.as_deref() != Some(query) || self.scrolled_hit != Some(active)
        });
        let mut find_scrolled = false;
        let mut editing = false;
        let mut opened_image: Option<(usize, Vec<markdown::ViewerImage>, usize)> = None;
        ui.row()
            .w_fill()
            .flex_wrap()
            .gap(6)
            .items_center()
            .children(|ui| {
                ui.text(format!("{} 轮对话", turns.len())).muted().text_sm();
                ui.spacer();
                if ui
                    .button("复制整段对话")
                    .icon(Icon::Clipboard)
                    .small()
                    .ghost()
                    .tooltip("按我 / Agent 分段复制纯文本，不带 Markdown 标记")
                    .clicked()
                {
                    let text = transcript_plain_text(turns);
                    if !text.is_empty() {
                        ui.copy_text(text);
                    }
                }
                if ui.button("全部收起").small().ghost().clicked() {
                    self.collapsed.extend(0..turns.len());
                }
                if ui.button("全部展开").small().ghost().clicked() {
                    self.collapsed.clear();
                    self.code_folds.clear();
                    self.code_pages.clear();
                    for (i, turn) in turns.iter().enumerate() {
                        if !turn.changes.is_empty() {
                            self.details.insert((i, "文件列表"), true);
                            self.details.insert((i, "更多文件"), true);
                            self.expanded_files.extend(turn.changes.iter().map(|c| (i, c.path.clone())));
                        }
                        for (key, entries, _) in turn.groups(defaults) {
                            if !entries.is_empty() { self.details.insert((i, key), true); }
                        }
                        for (answer, text) in [(false, turn.question.as_str()), (true, turn.answer.as_str())] {
                            for key in long_block_keys(i, answer, text) {
                                self.code_folds.insert(key, false);
                            }
                        }
                    }
                    self.scroll_hold = 2;
                }
            });
        // 智能跟随交给 CPUI 的粘底机制：手动上翻后暂停，回到末尾才恢复；手动档不粘底。
        let mode = crate::desktop::follow_mode();
        let (area, _) = ui.row().w_fill().fill().children_with_response(|ui| {
            let scroll = ui.scroll().fill().scrollbar_gutter();
            let scroll = if mode == crate::desktop::FollowMode::Manual {
                scroll
            } else {
                scroll.stick_to_end()
            };
            let (_, area) = scroll
                .gap(22)
                .children_with_response(|ui| {
                    let mut compaction_total = 0u32;
                    for (i, turn) in turns.iter().enumerate() {
                        let live = activity.is_some() && i + 1 == turns.len();
                        let started = hit_base;
                        let compaction_start = compaction_total;
                        compaction_total = compaction_total.saturating_add(turn.compactions());
                        // 索引仅在对应查询已扫描时有效；索引下一项不是本轮则跳过正文扫描。
                        let (question_marks, answer_marks) = match query.filter(|_| {
                            find.and_then(|find| find.hits)
                                .is_none_or(|hits| hits.get(hit_base) == Some(&i))
                        }) {
                            Some(query) => {
                                let marks = find_marks(&turn.question, query, hit_base, active);
                                hit_base += marks.len();
                                let answers = find_marks(&turn.answer, query, hit_base, active);
                                hit_base += answers.len();
                                (marks, answers)
                            }
                            None => (Vec::new(), Vec::new()),
                        };
                        // 当前命中落在本轮时，只在这一帧展开折叠轮次并把命中正文滚进视口。
                        let reveal_hit = find_changed && (started..hit_base).contains(&active);
                        let opened = reveal_hit && self.collapsed.remove(&i);
                        // 轮次容器返回 response，供大纲轨道与查找跳到该轮时滚动。
                        let turn_response = ui.key(i, |ui| {
                            ui.column().w_fill().gap(0).children_with_response(|ui| {
                                if turn.compactions() > 0 {
                                    let summary = turn.compaction_summary.as_str();
                                    let key = (i, "压缩摘要");
                                    for n in 0..turn.compactions() {
                                        let t = ui.theme();
                                        let last = n + 1 == turn.compactions();
                                        ui.row().w_fill().items_center().gap(8).py(3).children(|ui| {
                                            ui.column().w_fill().h(1).bg(t.border.alpha(0.7)).children(|_| {});
                                            ui.text(format!("上下文已压缩 · 第 {} 次", compaction_start + n + 1)).text_sm().muted();
                                            if last && !summary.is_empty() {
                                                let open = self.details.get(&key).copied().unwrap_or(false);
                                                let label = if open { "收起摘要" } else { "查看摘要" };
                                                if ui.button(label).small().ghost()
                                                    .icon_end(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                                                    .aria_label(if open { "收起压缩摘要" } else { "查看压缩摘要" })
                                                    .clicked()
                                                {
                                                    self.details.insert(key, !open);
                                                }
                                            }
                                            ui.column().w_fill().h(1).bg(t.border.alpha(0.7)).children(|_| {});
                                        });
                                    }
                                    if !summary.is_empty() {
                                        let open = self.details.get(&key).copied().unwrap_or(false);
                                        disclosure(ui, "压缩摘要", open, |ui| {
                                            ui.column().w_fill().pl(12).children(|ui| {
                                                self.compaction_summary(ui, summary);
                                            });
                                        });
                                    }
                                }
                                ui.row()
                                    .w_fill()
                                    .flex_wrap()
                                    .gap(4)
                                    .items_center()
                                    .children(|ui| {
                                        let closed = self.collapsed.contains(&i);
                                        let action = if closed { "展开" } else { "收起" };
                                        let scope = fold_scope(turn, live);
                                        let clicked = ui
                                            .button(format!("第 {} 轮", i + 1))
                                            .icon(if closed { Icon::ChevronRight } else { Icon::ChevronDown })
                                            .small()
                                            .ghost()
                                            .aria_label(format!("{action}第 {} 轮消息", i + 1))
                                            .clicked();
                                        if clicked {
                                            if closed {
                                                self.collapsed.remove(&i);
                                            } else {
                                                self.collapsed.insert(i);
                                            }
                                        }
                                        if !live && !turn.error.is_empty() {
                                            ui.badge(if turn.error == "已停止生成" {
                                                "已停止"
                                            } else {
                                                "调用失败"
                                            })
                                            .warning();
                                        }
                                        if closed {
                                            // 折叠后仍需靠问题摘要定位；展开时问题就在下方气泡里，不重复占行。
                                            ui.text(scope.summary)
                                                .text_sm()
                                                .muted()
                                                .w_fill()
                                                .truncate()
                                                .tooltip(&turn.question);
                                        } else {
                                            ui.spacer();
                                        }
                                        ui.text(&scope.detail).text_sm().muted().tooltip(&scope.detail);
                                        if !turn.question.is_empty()
                                            && ui
                                                .button("复制问题")
                                                .icon(Icon::Copy).icon_only().tooltip("复制问题")
                                                .small()
                                                .ghost()
                                                .aria_label("复制用户问题")
                                                .clicked()
                                        {
                                            ui.copy_text(&turn.question);
                                        }
                                        if closed && !turn.answer.is_empty()
                                            && ui
                                                .button("复制回答")
                                                .icon(Icon::Clipboard).icon_only().tooltip("复制回答")
                                                .small()
                                                .ghost()
                                                .aria_label("复制 Agent 回答")
                                                .clicked()
                                        {
                                            ui.copy_text(&turn.answer);
                                        }
                                    });
                                let closed = self.collapsed.contains(&i);
                                let body = |ui: &mut Ui<'_>| {
                                    if !turn.question.is_empty() {
                                        ui.row().w_fill().justify_end().children(|ui| {
                                            let t = ui.theme();
                                            let limit = ui.available_width() * 0.82;
                                            // 主题强调色只掺入一定比例，保持正文对比，又在浅色壁纸上能分辨气泡轮廓。
                                            let bubble = t.accent.mix(t.surface, if t.is_dark() { 0.72 } else { 0.82 });
                                            ui.column()
                                                .max_w(limit)
                                                .px(14).py(10)
                                                .gap(5)
                                                .rounded(14)
                                                .bg(bubble)
                                                .border(1, t.accent.alpha(if t.is_dark() { 0.34 } else { 0.24 }))
                                                .children(|ui| {
                                                    if !turn.images.is_empty() {
                                                        ui.row().flex_wrap().items_center().gap(6).children(|ui| {
                                                            for (n, pic) in turn.images.iter().enumerate() {
                                                                thumbs.show(ui, db, pic, n);
                                                            }
                                                        });
                                                    }
                                                    let folded = turn.question.chars().count() > 1024
                                                        && !self.expanded_questions.contains(&i)
                                                        && question_marks.is_empty();
                                                    let visible = if folded {
                                                        Cow::Owned(question_prefix(&turn.question, 1024))
                                                    } else {
                                                        Cow::Borrowed(turn.question.as_str())
                                                    };
                                                    self.body(ui, i, false, &visible, &question_marks, false, reveal_hit);
                                                    if turn.question.chars().count() > 1024 {
                                                        let label = if self.expanded_questions.contains(&i) || !question_marks.is_empty() {
                                                            "收起问题"
                                                        } else {
                                                            "展开完整问题"
                                                        };
                                                        if ui.button(label).small().ghost().clicked() {
                                                            if label == "收起问题" {
                                                                self.expanded_questions.remove(&i);
                                                            } else {
                                                                self.expanded_questions.insert(i);
                                                            }
                                                        }
                                                    }
                                                });
                                        });
                                    }
                                    ui.column().w_fill().pt(12).gap(9).children(|ui| {
                                        let agent = if turn.provider.is_empty() { "Agent" } else { &turn.provider };
                                        let t = ui.theme();
                                        ui.row().w_fill().gap(7).items_center().children(|ui| {
                                            if let Some((id, name)) = PROVIDERS.iter().find(|(id, _)| *id == turn.provider) {
                                                if !agent_icon::show(ui, id, 16.) {
                                                    ui.icon(Icon::Sparkle).size(16).text_color(t.accent);
                                                }
                                                ui.text(*name).font_semibold();
                                            } else {
                                                ui.icon(Icon::Sparkle).size(16).text_color(t.accent);
                                                ui.text(agent).font_semibold();
                                            }
                                            if !turn.effort.is_empty() {
                                                ui.text(format!("思考 · {}", turn.effort)).text_sm().muted()
                                                    .tooltip("本轮请求的强度，实际支持范围由模型决定");
                                            }
                                            if !turn.model.is_empty() {
                                                ui.text(&turn.model).text_sm().muted().w_fill().truncate().tooltip(&turn.model);
                                            }
                                        });
                                        self.records(ui, i, turn, live, defaults);
                                        self.body(ui, i, true, &turn.answer, &answer_marks, live, reveal_hit);
                                        if !turn.changes.is_empty() { self.changes(ui, i, turn); }
                                        ui.column().w_fill().gap(4).children(|ui| {
                                            if !live && !turn.error.is_empty() {
                                                if turn.error == "已停止生成" {
                                                    ui.text("已停止生成，本轮不计入上下文。")
                                                        .muted()
                                                        .w_fill();
                                                } else {
                                                    self.error_card(ui, i, &turn.error);
                                                }
                                            } else if !live && turn.answer.trim().is_empty() {
                                                ui.text("暂无回复内容").text_sm().muted();
                                            }
                                            ui.row().w_fill().gap(6).items_center().flex_wrap().children(|ui| {
                                                if !turn.answer.is_empty() && ui.button("复制回答").icon(Icon::Copy).icon_only()
                                                    .tooltip("复制回答").aria_label("复制 Agent 回答").small().ghost().clicked() {
                                                    ui.copy_text(&turn.answer);
                                                }
                                                if !live && !turn.question.is_empty() {
                                                    if !turn.successful() {
                                                        if ui
                                                            .button("重新编辑")
                                                            .small()
                                                            .ghost()
                                                            .disabled(!draft.is_empty() || !pictures.empty())
                                                            .aria_label("编辑本轮问题")
                                                            .clicked()
                                                        {
                                                            draft.clone_from(&turn.question);
                                                            pictures.items.clone_from(&turn.images);
                                                            editing = true;
                                                        } else if !draft.is_empty() || !pictures.empty() {
                                                            ui.text("请先处理已有草稿，再重新编辑。")
                                                                .text_sm()
                                                                .muted()
                                                                .w_fill();
                                                        }
                                                    }
                                                    if turn.successful()
                                                        && ui
                                                            .button("重试回答")
                                                            .icon(Icon::RotateCcw).icon_only().tooltip("重试回答")
                                                            .small()
                                                            .ghost()
                                                            .aria_label("重试本轮回答")
                                                            .clicked()
                                                    {
                                                        self.retry = Some(i);
                                                    }
                                                }
                                                if turn.successful()
                                                    && ui.button("从此处分支").icon(Icon::GitBranch).small().ghost()
                                                        .aria_label(format!("从第 {} 轮创建新对话", i + 1)).clicked()
                                                {
                                                    self.branch_from = Some(i);
                                                }
                                            });
                                            if turn.elapsed_ms > 0 {
                                                ui.text(format!("{:.1} 秒", turn.elapsed_ms as f64 / 1000.)).text_sm().muted();
                                            }
                                            if let Some(metrics) = &turn.metrics {
                                                metrics.show(ui, &turn.usage, turn.elapsed_ms);
                                            } else if !turn.usage.is_empty() {
                                                ui.text(&turn.usage).text_sm().muted();
                                            }
                                        });
                                    });
                                };
                                if opened {
                                    // 查找新命中展开折叠轮：本帧把动效时长设为 0，按完全展开布局定位，
                                    // 避免 disclosure 裁剪中 CPUI 拒绝定位；手动折叠仍走原动画。
                                    let still = cpui::Theme { motion: 0., ..ui.theme() };
                                    ui.with_theme(still, |ui| disclosure(ui, "turn", true, body));
                                } else {
                                    disclosure(ui, "turn", !closed, body);
                                }
                                // 跟随本轮末尾，长回答和整轮折叠都不遮住当前动作。
                                if live && let Some(text) = activity {
                                    let t = ui.theme();
                                    ui.row().w_fill().gap(7).items_center().py(2).children(|ui| {
                                        ui.icon(Icon::Sparkle).size(14).text_color(t.accent);
                                        ui.text(text).text_sm().muted().w_fill().truncate().tooltip(text);
                                    });
                                }
                            })
                            .1
                        });
                        // 右键落在本轮空白处时打开菜单；正文选区仍由 CPUI 自己的复制菜单接管。
                        let mut copy = None;
                        ui.context_menu(&turn_response).children(|ui| {
                            if !turn.question.is_empty()
                                && ui.menu_item("复制问题").icon(Icon::Copy).clicked()
                            {
                                copy = Some(turn.question.clone());
                            }
                            if !turn.answer.is_empty()
                                && ui.menu_item("复制回答").icon(Icon::Clipboard).clicked()
                            {
                                copy = Some(turn.answer.clone());
                            }
                            ui.menu_separator();
                            if ui.menu_item("复制整段对话").icon(Icon::Clipboard).clicked() {
                                copy = Some(transcript_plain_text(turns));
                            }
                        });
                        if let Some(text) = copy.filter(|text| !text.is_empty()) {
                            ui.copy_text(text);
                        }
                        if opened_image.is_none()
                            && let Some(path) = markdown::take_image_click(&self.typeset)
                        {
                            let images = markdown::turn_images(&self.typeset, &turn.question, &turn.answer);
                            if let Some(index) = images.iter().position(|image| image.path == path) {
                                opened_image = Some((i, images, index));
                            }
                        }
                        if self.run_jump == Some(i) {
                            ui.scroll_into_view(&turn_response);
                            self.run_jump = None;
                        }
                        // 命中正文已经由 body 滚到所在段落或代码块，这里只记录本帧滚过。
                        find_scrolled |= reveal_hit;
                    }
                });
            self.rail(ui, turns);
            if hit_base == 0 {
                // 无查询或无结果时忘掉旧定位，之后重新出现命中时仍按新命中展开并定位。
                self.scrolled_hit = None;
                self.scrolled_query = None;
                self.active_code = None;
            } else if find_scrolled {
                self.scrolled_hit = Some(active);
                self.scrolled_query = query.map(str::to_owned);
            }
            area
        });
        // 滚动指标判断偏离与到达：智能/始终的贴底由 CPUI 的 offset 与 at_end 跟踪用户上翻；
        // 始终额外按内容增长判断新回复；手动不贴底，只在首次布局与点「回到底部」时请求末尾。
        let metrics = ui.scroll_metrics(&area);
        let follow = mode == crate::desktop::FollowMode::Always && content_grew;
        // 手动档不粘底，首次打开仍先落在最新一条；此后新增内容不主动滚动。
        let first_manual = mode == crate::desktop::FollowMode::Manual && !self.laid_out && metrics.is_none();
        if self.scroll_hold > 0 {
            self.scroll_hold -= 1;
            if follow {
                ui.scroll_to_end(&area);
            } else {
                let offset = ui.scroll_offset(&area);
                ui.set_scroll_offset(&area, offset);
            }
        } else if follow {
            ui.scroll_to_end(&area);
        } else if first_manual {
            ui.scroll_to_end(&area);
        }
        self.laid_out |= metrics.is_some();
        // 偏离末尾时给出回到底部入口；智能与始终会给粘底复位，手动只在这帧滚一次。
        if !ui.is_scrolled_to_end(&area) && ui.button("回到底部").small().outline().clicked() {
            ui.scroll_to_end(&area);
        }
        if let Some((turn_index, images, index)) = opened_image {
            viewer = Some(ImageViewer {
                turn: turn_index,
                cwd: cwd.to_owned(),
                images,
                index,
                zoom: None,
            });
        }
        // 查看器只复用打开时收集的同轮画廊；当前轮消失或目录变化时关闭，不再重解析正文。
        let invalid = viewer.as_ref().is_some_and(|viewer| {
            turns.get(viewer.turn).is_none()
                || viewer.images.is_empty()
                || viewer.index >= viewer.images.len()
        });
        if invalid {
            viewer = None;
            ui.close_dialog(VIEWER_DIALOG);
        }
        if let Some(mut state) = viewer.take() {
            let mut close = false;
            let window_width = ui.window_size().0;
            ui.open_dialog(VIEWER_DIALOG);
            ui.sheet(VIEWER_DIALOG)
                .title("图片查看器")
                .side(Side::Right)
                .size((window_width - 16.0).clamp(320.0, 1200.0))
                .children(|ui| {
                    self.viewer_dialog(ui, &mut state, &mut close);
                });
            if close || ui.dialog_dismissed(VIEWER_DIALOG) || !ui.is_dialog_open(VIEWER_DIALOG) {
                ui.close_dialog(VIEWER_DIALOG);
            } else {
                viewer = Some(state);
            }
        }
        ui.local_mut(
            VIEWER_STATE,
            || None::<ImageViewer>,
            |last: &mut Option<ImageViewer>| *last = viewer,
        );
        editing
    }

    fn viewer_dialog(&mut self, ui: &mut Ui<'_>, state: &mut ImageViewer, close: &mut bool) {
        let (window_width, window_height) = ui.window_size();
        let viewport_width = ui
            .available_width()
            .min((window_width - 48.0).max(120.0))
            .max(120.0);
        let viewport_height = (window_height - 160.0).clamp(180.0, 900.0);
        let index = state.index;
        let total = state.images.len();
        let path_display = state.images[index].path.display().to_string();
        let loaded = markdown::viewer_image(&mut self.typeset, &state.images[index].path, ui);
        let (fit, ready) = match &loaded {
            markdown::ViewerImageState::Ready(bitmap) => (
                viewer_fit_zoom(bitmap.size(), (viewport_width, viewport_height)),
                true,
            ),
            _ => (1.0, false),
        };
        let zoom = state.zoom.map(viewer_clamp_zoom).unwrap_or(fit);
        let alt = state
            .images
            .get(index)
            .map(|image| image.alt.trim())
            .filter(|alt| !alt.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| path_display.clone());
        ui.column().w_fill().gap(8).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .gap(6)
                .items_center()
                .children(|ui| {
                    if ui
                        .button("上一张")
                        .icon(Icon::ChevronLeft)
                        .small()
                        .ghost()
                        .disabled(index == 0)
                        .aria_label("上一张")
                        .clicked()
                        && index > 0
                    {
                        state.index = index - 1;
                        state.zoom = None;
                    }
                    ui.text(format!("{}/{}", index + 1, total))
                        .text_sm()
                        .muted()
                        .tabular_nums(true);
                    if ui
                        .button("下一张")
                        .icon(Icon::ChevronRight)
                        .small()
                        .ghost()
                        .disabled(index + 1 >= total)
                        .aria_label("下一张")
                        .clicked()
                        && index + 1 < total
                    {
                        state.index = index + 1;
                        state.zoom = None;
                    }
                    ui.spacer();
                    if ui
                        .button("缩小")
                        .icon(Icon::ZoomOut)
                        .small()
                        .ghost()
                        .disabled(!ready || !viewer_can_zoom(zoom, false))
                        .aria_label("缩小")
                        .clicked()
                        && ready
                    {
                        state.zoom = Some(viewer_step_zoom(zoom, false));
                    }
                    ui.text(format!("{:.0}%", zoom * 100.0))
                        .text_sm()
                        .muted()
                        .tabular_nums(true);
                    if ui
                        .button("放大")
                        .icon(Icon::ZoomIn)
                        .small()
                        .ghost()
                        .disabled(!ready || !viewer_can_zoom(zoom, true))
                        .aria_label("放大")
                        .clicked()
                        && ready
                    {
                        state.zoom = Some(viewer_step_zoom(zoom, true));
                    }
                    if ui
                        .button("适合窗口")
                        .icon(Icon::Expand)
                        .small()
                        .ghost()
                        .aria_label("适合窗口")
                        .clicked()
                    {
                        state.zoom = None;
                    }
                    if ui
                        .button("关闭")
                        .icon(Icon::Close)
                        .small()
                        .ghost()
                        .aria_label("关闭")
                        .clicked()
                    {
                        *close = true;
                        ui.close_dialog(VIEWER_DIALOG);
                    }
                });
            ui.text(&alt)
                .text_sm()
                .muted()
                .w_fill()
                .truncate()
                .tooltip(&alt);
            ui.column()
                .w_fill()
                .h(viewport_height)
                .overflow_hidden()
                .items_center()
                .justify_center()
                .children(|ui| match loaded {
                    markdown::ViewerImageState::Ready(bitmap) => {
                        let (width, height) = bitmap.size();
                        ui.image(&bitmap)
                            .size(width.max(1) as f32 * zoom, height.max(1) as f32 * zoom)
                            .alt(&alt);
                    }
                    markdown::ViewerImageState::Loading => {
                        ui.text("正在加载图片…").text_sm().muted();
                    }
                    markdown::ViewerImageState::Failed => {
                        ui.text(format!("无法加载图片：{path_display}"))
                            .text_sm()
                            .muted()
                            .w_fill();
                    }
                });
        });
    }

    /// 压缩摘要按普通 Markdown 渲染，围栏代码复用消息区代码渲染与缓存。
    fn compaction_summary(&mut self, ui: &mut Ui<'_>, text: &str) {
        let mut rest = text;
        while let Some(block) = next_block(rest) {
            if !block.before.trim().is_empty() {
                markdown::prose_marked(ui, &mut self.typeset, block.before, &[]);
            }
            markdown::code_block_mode_cached(ui, &mut self.typeset, block.language, block.code, false);
            rest = &rest[block.consumed..];
        }
        if !rest.trim().is_empty() {
            markdown::prose_marked(ui, &mut self.typeset, rest, &[]);
        }
    }

    fn records(&mut self, ui: &mut Ui<'_>, i: usize, turn: &Turn, live: bool, defaults: super::Expand) {
        let groups = turn.groups(defaults);
        if groups.iter().all(|(_, entries, _)| entries.is_empty()) { return; }
        let t = ui.theme();
        ui.column().w_fill().gap(2).children(|ui| {
            ui.row().w_fill().flex_wrap().gap(4).items_center().children(|ui| {
                for (name, entries, default) in groups {
                    if entries.is_empty() { continue; }
                    let Some(last) = entries.last() else { continue };
                    let open = self.details.get(&(i, name)).copied().unwrap_or(default);
                    let action = if open { "收起" } else { "展开" };
                    // 按钮名称保留原无障碍名（展开运行记录/工具调用/思考阶段/思考摘要）供辅助技术与既有测试命中，
                    // 可见文本用图标+摘要区分，避免光秃秃的重复小箭头。
                    let aria = if name == "运行记录" {
                        format!("{action} Agent 执行步骤")
                    } else {
                        format!("{action}{name}")
                    };
                    if name == "运行记录" {
                        // 运行记录标题只显示最近一条步骤；折叠时不把内部摘要/思考细节全文铺进按钮标签。
                        let summary: String = if live || open { last.chars().take(36).collect() } else { "运行记录".into() };
                        let suffix = if (live || open) && last.chars().count() > 36 { "…" } else { "" };
                        let text = if live || open {
                            format!("{summary}{suffix} · {} 步", entries.len())
                        } else {
                            format!("{summary} · {} 步", entries.len())
                        };
                        if ui.button(text).icon(Icon::Terminal).icon_end(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                            .small().ghost().aria_label(aria).clicked()
                        {
                            self.details.insert((i, name), !open);
                        }
                    } else if name == "工具调用" {
                        // 工具调用按行结构化，组标题只报次数，不铺开状态明细。
                        let text = format!("调用了 {} 次工具", entries.len());
                        if ui.button(&text).small().ghost()
                            .icon(Icon::Wrench)
                            .icon_end(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                            .aria_label(aria)
                            .aria_value(&text)
                            .clicked()
                        {
                            self.details.insert((i, name), !open);
                        }
                    } else {
                        let text = format!("{name} · {} 条", entries.len());
                        if ui.button(text).small().ghost()
                            .icon_end(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                            .aria_label(aria).clicked()
                        {
                            self.details.insert((i, name), !open);
                        }
                    }
                }
            });
            for (name, entries, default) in groups {
                if entries.is_empty() { continue; }
                let open = self.details.get(&(i, name)).copied().unwrap_or(default);
                if name == "工具调用" {
                    self.tools(ui, entries, open);
                    continue;
                }
                disclosure(ui, name, open, |ui| {
                    // 左侧竖向轨道与圆点提示这一整段属于上方折叠组；不再重复打印组名。
                    ui.column().w_fill().pl(12).gap(3).children(|ui| {
                        for text in entries.iter() {
                            ui.row().w_fill().gap(7).items_start().children(|ui| {
                                ui.icon(Icon::Circle).size(8).text_color(t.muted_foreground);
                                ui.text(text).text_sm().muted().w_fill();
                            });
                        }
                    });
                });
            }
            // 任一展开组的底部提供收起入口，长记录不必滚回顶部找箭头（对应 Kettu ui-tcc-group__foot）。
            for (name, entries, default) in groups {
                if entries.is_empty() || !self.details.get(&(i, name)).copied().unwrap_or(default) { continue; }
                // 工具调用是紧凑列表，组标题就在上方几行内，不再给第二个收起入口。
                if name == "工具调用" { continue; }
                ui.row().w_fill().pt(2).children(|ui| {
                    if ui.button(format!("收起{name}")).icon(Icon::ChevronUp).small().ghost().clicked() {
                        self.details.insert((i, name), false);
                    }
                });
            }
        });
    }

    fn changes(&mut self, ui: &mut Ui<'_>, i: usize, turn: &Turn) {
        // 同一路径可被多次编辑，统计的是桥接层保留的片段，不是 Git 净增删。
        let mut files = BTreeMap::<&str, Vec<&super::Change>>::new();
        for change in &turn.changes { files.entry(&change.path).or_default().push(change); }
        let t = ui.theme();
        let key = (i, "文件列表");
        let mut visible = self.details.get(&key).copied().unwrap_or(true);
        ui.column().w_fill().rounded(12).bordered().bg(t.surface.mix(t.background, 0.3)).p(8).gap(0).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if ui.button(format!("{} 个文件有改动", files.len())).ghost()
                    .icon(if visible { Icon::ChevronDown } else { Icon::ChevronRight })
                    .tooltip(if visible { "收起文件列表" } else { "展开文件列表" }).clicked() {
                    visible = !visible;
                    self.details.insert(key, visible);
                }
                counts(ui, turn.changes.iter());
                if turn.changes.iter().any(|c| c.truncated) { ui.badge("部分差异").warning(); }
            });
            disclosure(ui, "文件列表", visible, |ui| {
                ui.separator();
                let more = (i, "更多文件");
                let all = self.details.get(&more).copied().unwrap_or(false);
                let total = files.len();
                for (path, edits) in files.into_iter().take(if all { total } else { 3 }) {
                    ui.key(path, |ui| {
                        let file = (i, path.to_owned());
                        let mut open = self.expanded_files.contains(&file);
                        let (toggle, row) = ui.row().w_fill().items_center().gap(7).pr(6).rounded(6)
                            .hover(|s| s.bg(t.muted)).children_with_response(|ui| {
                                let action = if open { "收起代码差异" } else { "展开代码差异" };
                                let toggle = ui.button(action).icon(if open { Icon::ChevronDown } else { Icon::ChevronRight })
                                    .small().ghost().icon_only().tooltip(format!("{action} · {path}")).clicked();
                                ui.icon(Icon::FileCode).size(15).text_color(t.accent);
                                ui.text(path).w_fill().truncate().tooltip(path);
                                counts(ui, edits.iter().copied());
                                toggle
                            });
                        if row.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                        if toggle || row.clicked() {
                            open = !open;
                            if open { self.expanded_files.insert(file); } else { self.expanded_files.remove(&file); }
                        }
                        disclosure(ui, "代码差异", open, |ui| {
                            for change in edits { change.show(ui); }
                        });
                    });
                }
                if total > 3 {
                    let label = if all { "收起其余文件".into() } else { format!("再显示 {} 个文件", total - 3) };
                    if ui.button(label).small().ghost().icon(if all { Icon::ChevronUp } else { Icon::ChevronDown }).clicked() {
                        self.details.insert(more, !all);
                    }
                }
            });
        });
    }

    /// 右侧会话大纲轨道：按轮次均分刻度，点击记下要跳的轮次，由 `show` 自己滚动。
    /// 轮次不足 3 时没有可跳转的跨度，不显示。
    fn rail(&mut self, ui: &mut Ui<'_>, turns: &[Turn]) {
        let items = outline(turns);
        if items.len() < 3 {
            return;
        }
        let t = ui.theme();
        let active = self.active_turn;
        let mut jump = None;
        // 间距只画在刻度内部，避免长会话的间距总和撑高消息区。
        ui.column().w(6.).h_fill().gap(0).children(|ui| {
            for (index, title) in items {
                let current = active == Some(index);
                let ink = if current { t.accent } else { t.muted_foreground.alpha(0.32) };
                let label = format!("跳到第 {} 轮：{title}", index + 1);
                let response = ui
                    .canvas(Sizing::FILL, Sizing::FILL)
                    .aria_role(Role::Button)
                    .aria_label(&label)
                    .paint(|p| {
                        let (w, h) = p.size();
                        let ink = if p.response().hovered() { t.accent } else { ink };
                        let inset = if h >= 3. { 1. } else { 0. };
                        p.rounded(Rect::new(0., inset, w, h - 2. * inset), 2., ink);
                    });
                ui.tooltip(&response, &label);
                if response.hovered() {
                    ui.set_cursor(cpui::CursorIcon::Pointer);
                }
                if response.clicked() {
                    jump = Some(index);
                }
            }
        });
        self.run_jump = jump.or(self.run_jump);
    }

    /// 工具调用逐条成行：状态图标 + 等宽名称 + 状态 + 可选耗时；桥接层不传参数与路径。
    fn tools(&mut self, ui: &mut Ui<'_>, entries: &[String], open: bool) {
        let t = ui.theme();
        disclosure(ui, "工具调用", open, |ui| {
            ui.column().w_fill().pl(12).gap(2).children(|ui| {
                for entry in entries {
                    let row = ToolRow::parse(entry);
                    let (icon, ink) = match row.state {
                        ToolState::Done => (Icon::Check, t.success),
                        ToolState::Failed => (Icon::Close, t.danger),
                        ToolState::Running => (Icon::Circle, t.accent),
                        ToolState::Unknown => (Icon::Circle, t.muted_foreground),
                    };
                    ui.row().w_fill().gap(7).items_center().children(|ui| {
                        ui.icon(icon).size(11).text_color(ink);
                        ui.text(row.name).mono().text_sm().muted();
                        ui.text(row.status).text_sm().text_color(ink);
                        if let Some(elapsed) = row.elapsed {
                            ui.text(elapsed).text_sm().muted().tabular_nums(true);
                        }
                        ui.spacer();
                    });
                }
            });
        });
    }

    /// 结构化错误卡：按关键词分类给标题与建议，原文默认收起，「复制诊断」只复制分类与原文。
    fn error_card(&mut self, ui: &mut Ui<'_>, i: usize, error: &str) {
        let t = ui.theme();
        let kind = ErrorKind::of(error);
        let key = (i, "错误原文");
        let mut open = self.details.get(&key).copied().unwrap_or(false);
        let initial = open;
        let card = t.danger.mix(t.background, if t.is_dark() { 0.86 } else { 0.93 });
        ui.column().w_fill().border(1, t.danger.alpha(0.35)).rounded(12).bg(card).p(10).gap(6).children(|ui| {
            ui.row().w_fill().gap(7).items_center().flex_wrap().children(|ui| {
                ui.icon(kind.icon()).size(15).text_color(t.danger);
                ui.text(kind.title()).font_semibold();
                ui.spacer();
                if ui
                    .button("复制诊断")
                    .icon(Icon::Copy)
                    .small()
                    .ghost()
                    .tooltip("复制错误分类与原文")
                    .aria_label("复制诊断")
                    .clicked()
                {
                    ui.copy_text(&error_diagnosis(kind, error));
                }
                if ui
                    .button(if open { "收起原文" } else { "展开原文" })
                    .icon(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                    .small()
                    .ghost()
                    .aria_label(if open { "收起错误原文" } else { "展开错误原文" })
                    .clicked()
                {
                    open = !open;
                }
            });
            ui.text(kind.advice()).text_sm().muted().w_fill();
            disclosure(ui, "错误原文", open, |ui| {
                ui.scroll().w_fill().max_h(180.).children(|ui| {
                    ui.text(error).mono().text_sm().w_fill();
                });
            });
        });
        if open != initial {
            self.details.insert(key, open);
        }
    }

    fn body(
        &mut self,
        ui: &mut Ui<'_>,
        turn: usize,
        answer: bool,
        text: &str,
        marks: &[markdown::Mark],
        live: bool,
        reveal: bool,
    ) {
        let theme = ui.theme();
        // 减少动效时 theme.motion 为 0，直接走原渲染路径，不建动画也不分块。
        let fade = live && theme.motion > 0.0;
        let base = theme.font_size;
        // 当前命中的字节位置；即使本帧不重新定位，也用来识别命中是否换到了代码块或流式块已闭合。
        let active_at = marks.iter().find_map(|(start, _, active)| active.then_some(*start));
        let mut active_in_code = false;
        let mut cursor = 0;
        while let Some(block) = next_block(&text[cursor..]) {
            let before_marks = markdown::block_marks(marks, cursor, cursor + block.before.len());
            prose_blocks_live(
                ui,
                &mut self.typeset,
                turn,
                answer,
                cursor,
                block.before,
                &before_marks,
                fade,
                base,
                reveal,
            );
            let code_start = cursor + block.code_start;
            let code_end = code_start + block.code.len();
            let hit_in_code = active_at.filter(|at| *at >= code_start && *at < code_end);
            active_in_code |= hit_in_code.is_some();
            let code_state = hit_in_code.map(|at| ActiveCode {
                turn,
                answer,
                at,
                closed: block.closed,
            });
            // 命中首次落入、换到别处或未闭合块闭合时展开并翻到命中页；普通追加不抢手动折叠与翻页。
            let code_reveal = hit_in_code.is_some() && (reveal || self.active_code != code_state);
            // 命中落在围栏头尾（非正文）时仍按原方式滚整张卡片；正文命中留给代码块行内定位。
            let block_hit = active_at.is_some_and(|at| {
                let from = cursor + block.before.len();
                at >= from && at < cursor + block.consumed
            });
            let key = (turn, answer, cursor + block.before.len());
            ui.key(key, |ui| {
                let shown = if fade { fade_shown(ui) } else { 1.0 };
                let t = ui.theme();
                let lang_label = {
                    let mapped = markdown::display_language(block.language);
                    if mapped.is_empty() {
                        block.language
                    } else {
                        mapped
                    }
                };
                let (line_count, hidden_lines, preview_code) = code_preview(block.code);
                let foldable = block.closed && line_count > FOLD_OVER;
                // 已闭合的长代码默认折到前 7 行；未闭合的流式块不自动折，短块仍可手动收起。
                let mut folded = self
                    .code_folds
                    .get(&key)
                    .copied()
                    .unwrap_or(foldable);
                // 展开后一次排版几万行会拖慢每帧，按 200 行分页；流式未闭合块仍不分页展示。
                let pages = if block.closed { line_count.div_ceil(PAGE_LINES) } else { 1 };
                let mut page = if pages > 1 {
                    self.code_pages.get(&key).copied().unwrap_or(0).min(pages - 1)
                } else {
                    0
                };
                // 只在命中代码位置变化或未闭合块闭合时展开并翻到命中页一次；之后不再干预手动操作。
                if code_reveal {
                    self.active_code = code_state;
                    if folded {
                        self.code_folds.insert(key, false);
                        folded = false;
                    }
                    if let Some(at) = hit_in_code.filter(|_| pages > 1) {
                        let hit_page = (block.code[..at - code_start]
                            .bytes()
                            .filter(|byte| *byte == b'\n')
                            .count()
                            / PAGE_LINES)
                            .min(pages - 1);
                        if hit_page != page {
                            self.code_pages.insert(key, hit_page);
                            page = hit_page;
                        }
                    }
                }
                let paged = pages > 1 && !folded;
                let wrapping = self.code_wraps.contains(&key);
                let card_bg = markdown::code_background(&t);
                let header_bg = card_bg.mix(t.foreground, if t.is_dark() { 0.035 } else { 0.025 });
                let card_edge = t.border.mix(t.muted_foreground, if t.is_dark() { 0.22 } else { 0.10 });
                let copied = self.copied_code == Some(key);
                // 对应 Kettu .block-frame：外层卡片统一圆角、细边与唯一底色，顶栏独立 rounded_t，正文布局保持透明避免重复铺底遮边。
                let card = ui.column().w_fill().gap(0).border(1, card_edge).rounded(10).bg(card_bg);
                let card = if fade {
                    card.opacity(shown).translate(0, -4.0 * (1.0 - shown))
                } else {
                    card
                };
                let ((), card_response) = card.children_with_response(|ui| {
                        ui.row()
                            .w_fill()
                            .bg(header_bg)
                            .rounded_t(9)
                            .px(12)
                            .py(5)
                            .flex_wrap()
                            .gap(8)
                            .items_center()
                            .children(|ui| {
                                ui.text(format!("{line_count} 行")).text_sm().muted();
                                if !block.closed {
                                    ui.text("接收中").text_sm().muted();
                                } else if foldable && folded {
                                    ui.text(format!("已折叠 · 预览前 {FOLDED_LINES} 行"))
                                        .text_sm()
                                        .text_color(t.accent)
                                        .tooltip("代码已折叠为预览，点击右侧箭头或底部按钮展开全文");
                                }
                                if paged {
                                    ui.text(format!("第 {}/{} 页", page + 1, pages))
                                        .text_sm()
                                        .muted()
                                        .tooltip("超长代码块按 200 行分页，避免一次排版整块");
                                }
                                ui.spacer();
                                // 语言标签落在代码卡顶部右侧，未知语言保留围栏原文。
                                ui.icon(Icon::Code).size(14).text_color(t.muted_foreground);
                                ui.text(lang_label).mono().text_sm().muted().tooltip(lang_label);
                                if paged && page > 0
                                    && ui.button("上一页").icon(Icon::ChevronLeft).small().ghost().clicked()
                                {
                                    self.code_pages.insert(key, page - 1);
                                    self.scroll_hold = 2;
                                }
                                if paged && page + 1 < pages
                                    && ui.button("下一页").icon(Icon::ChevronRight).small().ghost().clicked()
                                {
                                    self.code_pages.insert(key, page + 1);
                                    self.scroll_hold = 2;
                                }
                                let fold_label = if folded { "展开代码" } else { "收起代码" };
                                if ui
                                    .button(fold_label)
                                    .icon(if folded { Icon::ChevronDown } else { Icon::ChevronUp })
                                    .icon_only()
                                    .tooltip(fold_label)
                                    .small()
                                    .ghost()
                                    .clicked()
                                {
                                    self.code_folds.insert(key, !folded);
                                    self.scroll_hold = 2;
                                }
                                let wrap_tip = if wrapping { "关闭自动换行" } else { "自动换行" };
                                if ui
                                    .button("切换代码换行")
                                    .icon(if wrapping { Icon::AlignLeft } else { Icon::ReturnKey })
                                    .icon_only()
                                    .tooltip(wrap_tip)
                                    .small()
                                    .ghost()
                                    .clicked()
                                {
                                    if wrapping {
                                        self.code_wraps.remove(&key);
                                    } else {
                                        self.code_wraps.insert(key);
                                    }
                                }
                                if block.closed
                                    && ui
                                        .button("在终端运行")
                                        .icon(Icon::Terminal)
                                        .icon_only()
                                        .tooltip("在终端运行这段代码")
                                        .small()
                                        .ghost()
                                        .aria_label("在终端运行代码块")
                                        .clicked()
                                {
                                    self.run_code = Some(block.code.to_owned());
                                }
                                if ui
                                    .button(if copied { "已复制" } else { "复制代码" })
                                    .icon(if copied { Icon::Check } else { Icon::Copy })
                                    .icon_only()
                                    .tooltip(if copied { "已复制代码" } else { "复制代码" })
                                    .small()
                                    .ghost()
                                    .aria_label("复制代码块")
                                    .clicked()
                                {
                                    ui.copy_text(block.code);
                                    self.copied_code = Some(key);
                                }
                            });
                        if folded && foldable {
                            let preview_marks = markdown::block_marks(marks, code_start, code_start + preview_code.len());
                            markdown::code_block_marked(ui, &mut self.typeset, block.language, preview_code, wrapping, &preview_marks, code_reveal);
                            // Kettu .block-frame-fold[data-folded]：透明到卡片底色的渐变提示下方还有隐藏行。
                            ui.column()
                                .w_fill()
                                .h(22)
                                .mt(-22)
                                .bg_gradient(cpui::Gradient::linear(
                                    180.0,
                                    card_bg.alpha(0.0),
                                    card_bg,
                                ))
                                .children(|_| {});
                            ui.row().w_fill().justify_center().pb(8).pt(1).children(|ui| {
                                let clicked = ui.with_theme(t.with_radius(999), |ui| {
                                    ui.button(format!("再显示 {hidden_lines} 行")).small().outline().clicked()
                                });
                                if clicked {
                                    self.code_folds.insert(key, false);
                                    self.scroll_hold = 2;
                                }
                            });
                        } else if !folded {
                            let range = if pages > 1 {
                                page_bounds(block.code, page, PAGE_LINES)
                            } else {
                                0..block.code.len()
                            };
                            let shown_marks = markdown::block_marks(
                                marks,
                                code_start + range.start,
                                code_start + range.end,
                            );
                            let shown = &block.code[range];
                            markdown::code_block_marked(ui, &mut self.typeset, block.language, shown, wrapping, &shown_marks, code_reveal);
                            if foldable {
                                ui.row().w_fill().justify_center().py(6).children(|ui| {
                                    let clicked = ui.with_theme(t.with_radius(999), |ui| {
                                        ui.button("收起").small().outline().clicked()
                                    });
                                    if clicked {
                                        self.code_folds.insert(key, true);
                                        self.scroll_hold = 2;
                                    }
                                });
                            }
                        }
                    });
                if reveal && block_hit && hit_in_code.is_none() {
                    ui.scroll_into_view(&card_response);
                }
            });
            cursor += block.consumed;
        }
        let tail = &text[cursor..];
        let tail_marks = markdown::block_marks(marks, cursor, text.len());
        prose_blocks_live(
            ui,
            &mut self.typeset,
            turn,
            answer,
            cursor,
            tail,
            &tail_marks,
            fade,
            base,
            reveal,
        );
        // 命中切回普通正文时清掉代码定位，之后再次命中代码仍算首次。
        if active_at.is_some() && !active_in_code {
            self.active_code = None;
        }
    }
}

fn counts<'a>(ui: &mut Ui<'_>, edits: impl Iterator<Item = &'a super::Change>) {
    let t = ui.theme();
    let rows = |s: &str| if s.is_empty() { 0 } else { s.split('\n').count() };
    let (added, removed) = edits.fold((0, 0), |(a, r), c| (a + rows(&c.after), r + rows(&c.before)));
    for (sign, amount, ink) in [("+", added, t.success), ("−", removed, t.danger)] {
        if amount > 0 {
            ui.text(format!("{sign}{amount}")).mono().text_sm().text_color(ink.mix(t.foreground, 0.2))
                .tooltip("按本轮各次编辑显示的差异行累计，并非 Git 净变化");
        }
    }
}

/// 并排差异至少要这么宽才分左右两列，再窄就退回上下两段，避免每列只剩几个字。
const DIFF_SIDE_MIN: f32 = 560.;

/// 差异文本的逐行切分；空串按零行处理，与 `counts` 的行数口径一致（纯新增或纯删除）。
fn change_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.split('\n').collect()
    }
}

/// 把逐词区间（按 Unicode 字符计）落到行文本上，返回交替的「是否标记, 文本片段」。
fn diff_runs<'a>(line: &'a str, marks: &[Range<usize>]) -> Vec<(bool, &'a str)> {
    if line.is_empty() {
        return Vec::new();
    }
    if marks.is_empty() {
        return vec![(false, line)];
    }
    let count = line.chars().count();
    if marks.len() == 1 && marks[0].start == 0 && marks[0].end >= count {
        return vec![(true, line)];
    }
    // 逐词算法仅为不超过 512 字符的行生成多个区间；长行会整体标记，避免构造大偏移表。
    let mut byte_at: Vec<usize> = line.char_indices().map(|(at, _)| at).collect();
    byte_at.push(line.len());
    let mut runs = Vec::new();
    let mut at = 0usize;
    for mark in marks {
        // 区间按行长截断；`word_diff_ranges` 已合并相邻且保序，仍按游标跳过已画部分。
        let (start, end) = (mark.start.min(count), mark.end.min(count));
        if start > at {
            runs.push((false, &line[byte_at[at]..byte_at[start]]));
        }
        let from = start.max(at);
        if end > from {
            runs.push((true, &line[byte_at[from]..byte_at[end]]));
            at = end;
        }
    }
    if at < count {
        runs.push((false, &line[byte_at[at]..byte_at[count]]));
    }
    runs
}

/// 差异一侧的一行：行号、+/- 标识与逐词着色的正文。`line` 为 `None` 表示这一侧没有对应行，留空占位。
fn diff_cell(
    ui: &mut Ui<'_>,
    line_number: usize,
    sign: &str,
    color: cpui::Color,
    line: Option<&str>,
    marks: &[Range<usize>],
) {
    let Some(line) = line else {
        ui.column().w_fill().children(|_| {});
        return;
    };
    let t = ui.theme();
    let panel = t.surface.mix(color, if t.is_dark() { 0.18 } else { 0.10 });
    // 逐词底色比整格底色更重，指出这一行里真正改动的词。
    let hit = t.surface.mix(color, if t.is_dark() { 0.46 } else { 0.30 });
    ui.row()
        .w_fill()
        .px(9)
        .py(2)
        .gap(8)
        .items_start()
        .bg(panel)
        .children(|ui| {
            ui.text(format!("{line_number} {sign}")).mono().text_sm();
            let runs = diff_runs(line, marks);
            ui.rich_text::<()>(|rt| {
                if runs.is_empty() {
                    rt.text(" ").mono();
                }
                for (marked, slice) in &runs {
                    let run = rt.text(*slice).mono();
                    if *marked {
                        run.text_color(color.mix(t.foreground, 0.35)).bg(hit);
                    }
                }
            })
            .text_sm()
            .w_fill();
        });
}

impl super::Change {
    pub(super) fn show(&self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        let old = change_lines(&self.before);
        let new = change_lines(&self.after);
        let side_by_side = ui.available_width() >= DIFF_SIDE_MIN;
        ui.column()
            .w_fill()
            .gap(0)
            .rounded(6)
            .bordered()
            .p(2)
            .children(|ui| {
                if self.truncated {
                    ui.badge("部分差异").warning();
                }
                for index in 0..old.len().max(new.len()) {
                    let (before, after) = (old.get(index).copied(), new.get(index).copied());
                    // 逐行计算并立即绘制，避免在每帧为整块差异物化两侧的行与区间向量。
                    let (old_marks, new_marks) = match (before, after) {
                        (Some(before), Some(after)) => diff::word_diff_ranges(before, after),
                        _ => (Vec::new(), Vec::new()),
                    };
                    let line_number = self.start.saturating_add(index);
                    if side_by_side {
                        // 原文在左、新文在右，同一索引同一行。
                        ui.row().w_fill().items_start().children(|ui| {
                            diff_cell(ui, line_number, "−", t.danger, before, &old_marks);
                            diff_cell(ui, line_number, "+", t.success, after, &new_marks);
                        });
                    } else {
                        // 窄宽度分不开两列时按行上下显示，避免为两列挤压文本。
                        if before.is_some() {
                            diff_cell(ui, line_number, "−", t.danger, before, &old_marks);
                        }
                        if after.is_some() {
                            diff_cell(ui, line_number, "+", t.success, after, &new_marks);
                        }
                    }
                }
            });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum UsageSegment {
    CacheRead,
    Input,
    Output,
    CacheWrite,
}

/// 按缓存读、未命中、输出、缓存写拆分本轮 Token；缓存计数超过总输入时按总输入截断，0 值不占分段。
fn usage_segments(
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
) -> Vec<(UsageSegment, u64)> {
    let write = cache_write.min(input);
    let read = cache_read.min(input - write);
    let miss = input - read - write;
    [
        (UsageSegment::CacheRead, read),
        (UsageSegment::Input, miss),
        (UsageSegment::Output, output),
        (UsageSegment::CacheWrite, write),
    ]
    .into_iter()
    .filter(|(_, tokens)| *tokens > 0)
    .collect()
}

/// 比例条与图例共用配色：正文色与强调色通过不同透明度区分四段。
fn segment_color(theme: cpui::Theme, segment: UsageSegment) -> cpui::Color {
    match segment {
        UsageSegment::CacheRead => theme.foreground.alpha(0.24),
        UsageSegment::Input => theme.foreground.alpha(0.51),
        UsageSegment::Output => theme.accent.alpha(0.86),
        UsageSegment::CacheWrite => theme.accent.alpha(0.36),
    }
}

fn token_speed(output: u64, elapsed_ms: u64) -> String {
    if elapsed_ms == 0 {
        return "— tokens/s".into();
    }
    let per_second = output as f64 * 1000. / elapsed_ms as f64;
    if per_second >= 100. {
        format!("{per_second:.0} tokens/s")
    } else {
        format!("{per_second:.1} tokens/s")
    }
}

fn cost_text(cost: Option<f64>) -> Option<String> {
    let cost = cost.filter(|value| value.is_finite() && *value >= 0.)?;
    Some(if cost >= 1. { format!("${cost:.2}") } else { format!("${cost:.4}") })
}

/// 胶囊可见文案：速度 · 总 Token，有费用时追加费用。
fn capsule_label(input: u64, output: u64, elapsed_ms: u64, cost: Option<f64>) -> String {
    let total = input.saturating_add(output);
    let mut label = format!("{} · {total} Token", token_speed(output, elapsed_ms));
    if let Some(cost) = cost_text(cost) {
        label.push_str(" · ");
        label.push_str(&cost);
    }
    label
}

fn detail_line(ui: &mut Ui<'_>, label: &str, value: &str, sub: bool, segment: Option<UsageSegment>) {
    let t = ui.theme();
    ui.row().w_fill().items_center().gap(6).children(|ui| {
        if sub {
            ui.column().w(8.).children(|_| {});
        }
        if let Some(segment) = segment {
            ui.column().w(7.).h(7.).rounded(2.).bg(segment_color(t, segment)).children(|_| {});
        }
        ui.text(label).text_sm().muted();
        ui.spacer();
        ui.text(value).text_sm().tabular_nums(true);
    });
}

impl super::Metrics {
    fn show(&self, ui: &mut Ui<'_>, usage: &str, elapsed_ms: u64) {
        let (Some(input), Some(output)) = (self.input, self.output) else {
            // 数值未收齐（旧记录只有文字用量）时保留原来的逐项 muted 文字。
            if !usage.is_empty() {
                ui.text(usage).text_sm().muted();
            }
            if let Some(read) = self.cache_read {
                let rate = self.input.filter(|&n| n > 0).map(|n| format!(" · {:.1}%", 100. * read as f64 / n as f64)).unwrap_or_default();
                ui.text(format!("缓存读 {read}{rate}")).text_sm().muted().tooltip("缓存读取量占本轮累计输入的比例");
            }
            if let Some(write) = self.cache_write {
                ui.text(format!("缓存写 {write}")).text_sm().muted();
            }
            if let (Some(used), Some(limit)) = (self.context_used, self.context_limit) {
                ui.text(format!("上下文 {used}/{limit}")).text_sm().muted().tooltip("最后一次模型调用的上下文用量与容量");
            }
            ui.text(format!("MCP {}", self.mcp)).text_sm().muted().tooltip("本轮批准启用的服务数，不代表连接成功");
            return;
        };
        let write = self.cache_write.unwrap_or(0).min(input);
        let read = self.cache_read.unwrap_or(0).min(input - write);
        let segments = usage_segments(input, output, read, write);
        let label = capsule_label(input, output, elapsed_ms, self.cost);
        let detail = self.detail_text(input, output);
        let t = ui.theme();
        let font = Font::ui(t.font_size_sm);
        let height = 22.;
        let width = 9. + 30. + 6. + ui.font_system().measure(font, &label) + 9.;
        let font_metrics = ui.font_system().metrics(font);
        let text_y = (height - (font_metrics.ascent + font_metrics.descent)) / 2.;
        let response = ui
            .canvas(width, height)
            .rounded(11.)
            .focusable()
            .aria_role(Role::Meter)
            .aria_label(format!("本轮用量：{label}"))
            .aria_value(label.clone())
            .aria_description(detail)
            .paint(|p| {
                let t = *p.theme();
                let (w, h) = p.size();
                let hot = p.response().hovered() || p.response().focused();
                let bg = if hot { t.muted } else { t.surface.mix(t.muted, 0.55) };
                p.rounded(Rect::new(0., 0., w, h), 11., bg);
                let bar = Rect::new(9., (h - 4.) / 2., 30., 4.);
                p.rounded(bar, 2., t.muted);
                let total: u64 = segments.iter().map(|(_, tokens)| *tokens).sum();
                if total > 0 {
                    let gap = if segments.len() > 1 { 1. } else { 0. };
                    let usable = bar.w - gap * (segments.len() - 1) as f32;
                    let mut x = bar.x;
                    for (segment, tokens) in &segments {
                        let seg_w = (usable * *tokens as f32 / total as f32).max(1.);
                        p.rounded(Rect::new(x, bar.y, seg_w, bar.h), 2., segment_color(t, *segment));
                        x += seg_w + gap;
                    }
                }
                let ink = if hot { t.foreground } else { t.muted_foreground };
                p.text(font, (bar.x + bar.w + 6., text_y), &label, ink);
            });
        // 浮层只展示本轮字段，不做用量看板的第二入口。
        let _ = ui.hover_card(&response).side(Side::Top).align(Align::Start).w(272.).children(|ui| {
            self.details(ui, input, output, read, write);
        });
    }

    /// 无障碍描述：与浮层同口径的本轮字段摘要。
    fn detail_text(&self, input: u64, output: u64) -> String {
        let write = self.cache_write.unwrap_or(0).min(input);
        let read = self.cache_read.unwrap_or(0).min(input - write);
        let miss = input.saturating_sub(read.saturating_add(write));
        let mut text = format!("输入 {input}（缓存读 {read}、未命中 {miss}、写入 {write}），输出 {output}");
        if input > 0 && self.cache_read.is_some() {
            text.push_str(&format!("，缓存命中率 {:.1}%", 100. * read as f64 / input as f64));
        }
        if let (Some(used), Some(limit)) = (self.context_used, self.context_limit) {
            text.push_str(&format!("，上下文 {used}/{limit}"));
        }
        text.push_str(&format!("，MCP {}", self.mcp));
        text
    }

    fn details(&self, ui: &mut Ui<'_>, input: u64, output: u64, read: u64, write: u64) {
        let miss = input.saturating_sub(read.saturating_add(write));
        let total = input.saturating_add(output);
        let t = ui.theme();
        ui.column().w_fill().gap(6).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("本轮用量").text_sm().font_semibold();
                ui.spacer();
                ui.text(format!("{total} Token")).text_sm().muted();
            });
            detail_line(ui, "输入", &input.to_string(), false, None);
            if self.cache_read.is_some() {
                detail_line(ui, "缓存读", &read.to_string(), true, Some(UsageSegment::CacheRead));
            }
            detail_line(ui, "未命中", &miss.to_string(), true, Some(UsageSegment::Input));
            if self.cache_write.is_some() {
                detail_line(ui, "缓存写", &write.to_string(), true, Some(UsageSegment::CacheWrite));
            }
            detail_line(ui, "输出", &output.to_string(), false, Some(UsageSegment::Output));
            if input > 0 {
                let hit_rate = 100. * read as f64 / input as f64;
                let values = [read, miss, write];
                let share_total = (read + miss + write).max(1) as f32;
                ui.column().w_fill().gap(4).children(|ui| {
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text("缓存命中率").text_sm();
                        ui.spacer();
                        ui.text(format!("{hit_rate:.1}%")).text_sm().font_semibold().tabular_nums(true);
                    });
                    ui.canvas(Sizing::FILL, 6.).rounded(3.).pointer_events_none().paint(|p| {
                        let (w, h) = p.size();
                        p.rounded(Rect::new(0., 0., w, h), 3., t.muted);
                        let mut x = 0.;
                        for (segment, value) in [
                            (UsageSegment::CacheRead, values[0]),
                            (UsageSegment::Input, values[1]),
                            (UsageSegment::CacheWrite, values[2]),
                        ] {
                            if value == 0 {
                                continue;
                            }
                            let seg_w = (w * value as f32 / share_total).max(1.);
                            p.rounded(Rect::new(x, 0., seg_w, h), 3., segment_color(t, segment));
                            x += seg_w;
                        }
                    });
                    ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                        for (segment, name, value) in [
                            (UsageSegment::CacheRead, "命中", values[0]),
                            (UsageSegment::Input, "未命中", values[1]),
                            (UsageSegment::CacheWrite, "写入", values[2]),
                        ] {
                            if segment == UsageSegment::CacheRead && self.cache_read.is_none() {
                                continue;
                            }
                            if segment == UsageSegment::CacheWrite && self.cache_write.is_none() {
                                continue;
                            }
                            ui.row().items_center().gap(4).children(|ui| {
                                ui.column().w(7.).h(7.).rounded(2.).bg(segment_color(t, segment)).children(|_| {});
                                ui.text(format!("{name} {:.1}%", 100. * value as f64 / share_total as f64))
                                    .text_sm()
                                    .muted();
                            });
                        }
                    });
                });
            }
            if let (Some(used), Some(limit)) = (self.context_used, self.context_limit) {
                detail_line(ui, "上下文", &format!("{used}/{limit}"), false, None);
            }
            ui.text(format!("MCP {}", self.mcp)).text_sm().muted().tooltip("本轮批准启用的服务数，不代表连接成功");
        });
    }
}

/// 按会话、轮次和代码块隔离高度。只裁剪外层，保留收起反向动画；
/// reveal 在收起时立即停止命中，过渡中的复制、编辑按钮不会误触。
fn disclosure(ui: &mut Ui<'_>, key: &'static str, open: bool, body: impl FnOnce(&mut Ui<'_>)) {
    ui.key(key, |ui| {
        let full = ui.local("height", || 0.0_f32);
        let measured = ui.reveal("body", open).children(|ui, shown| {
            let mut clip = ui.column().w_fill();
            if shown < 1.0 {
                clip = clip.h(full * shown).overflow_hidden();
            }
            clip.children(|ui| {
                let (_, content) = ui
                    .column()
                    .w_fill()
                    .pt(6)
                    .gap(6)
                    .opacity(shown)
                    .translate(0, -4.0 * (1.0 - shown))
                    .children_with_response(body);
                content.rect().h
            })
        });
        if let Some(height) = measured.filter(|&h| h > 0.0 && h != full) {
            ui.local_mut("height", || height, |last| *last = height);
        }
    });
}

/// 工具调用的三种已知状态与兜底；未知状态只显示灰色，不猜进度。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ToolState {
    Done,
    Failed,
    Running,
    Unknown,
}

/// 桥接层只发「名称 · 状态」或「名称 · 状态 · 耗时」，不含参数、路径与命令内容。
#[derive(Debug, PartialEq)]
struct ToolRow<'a> {
    name: &'a str,
    status: &'a str,
    elapsed: Option<&'a str>,
    state: ToolState,
}

impl<'a> ToolRow<'a> {
    fn parse(text: &'a str) -> Self {
        let mut parts = text.split(" · ");
        let name = parts.next().unwrap_or_default().trim();
        let status = parts.next().unwrap_or_default().trim();
        let elapsed = parts.next().map(str::trim).filter(|part| !part.is_empty());
        let state = match status {
            "已完成" => ToolState::Done,
            "失败" => ToolState::Failed,
            "执行中" => ToolState::Running,
            _ => ToolState::Unknown,
        };
        Self { name, status, elapsed, state }
    }
}

/// 错误分类只决定卡片标题与建议，原文照原样留着展开。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ErrorKind {
    Quota,
    Timeout,
    MissingCommand,
    Auth,
    Other,
}

impl ErrorKind {
    fn of(error: &str) -> Self {
        let text = error.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
        if has(&["额度", "余额", "配额", "quota", "balance", "credit", "402"]) {
            Self::Quota
        } else if has(&["timeout", "timed out", "超时", "etimedout"]) {
            Self::Timeout
        } else if has(&["未安装", "not found", "command not found", "no such file", "enoent"]) {
            Self::MissingCommand
        } else if has(&["鉴权", "auth", "unauthorized", "401", "403", "forbidden", "login"]) {
            Self::Auth
        } else {
            Self::Other
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Quota => "额度不足",
            Self::Timeout => "请求超时",
            Self::MissingCommand => "环境缺少命令",
            Self::Auth => "鉴权失败",
            Self::Other => "请求失败",
        }
    }

    fn advice(self) -> &'static str {
        match self {
            Self::Quota => "请充值或切换其他 provider",
            Self::Timeout => "稍后重试，或换用响应更快的模型",
            Self::MissingCommand => "确认本机已安装该 Agent",
            Self::Auth => "检查本机 Agent 的登录状态后重试",
            Self::Other => "展开原文查看完整错误，再决定是否重试",
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Quota => Icon::CreditCard,
            Self::Timeout => Icon::Clock,
            Self::MissingCommand => Icon::Terminal,
            Self::Auth => Icon::LockKeyhole,
            Self::Other => Icon::Warning,
        }
    }
}

/// 复制给别人的诊断只含分类与原文，不另外拼会话、路径或凭据。
fn error_diagnosis(kind: ErrorKind, error: &str) -> String {
    format!("{}\n{error}", kind.title())
}

const FOLD_OVER: usize = 20;
const FOLDED_LINES: usize = 7;
/// 超长代码块展开后每页行数，与 Kettu `long-code` 的视口行数同量级。
const PAGE_LINES: usize = 200;

struct FoldScope {
    summary: String,
    detail: String,
}

/// 把多行问题压成一行，折叠后仍能用问题摘要定位。
fn fold_scope(turn: &Turn, live: bool) -> FoldScope {
    let source = if turn.question.trim().is_empty() {
        turn.answer.as_str()
    } else {
        turn.question.as_str()
    };
    let mut chars = source.trim().chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c });
    let mut summary: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        summary.push('…');
    }
    if summary.is_empty() {
        summary.push_str("（空消息）");
    }
    let mut parts = Vec::new();
    if turn.elapsed_ms > 0 {
        parts.push(format!("{:.1}s", turn.elapsed_ms as f64 / 1000.));
    }
    let steps = turn.steps.len() + turn.thinking.len() + turn.summaries.len() + turn.tools.len();
    if steps > 0 {
        parts.push(format!("{steps} 条记录"));
    }
    if !turn.answer.trim().is_empty() {
        parts.push(format!("回答 {} 字", turn.answer.chars().count()));
    } else if !live {
        parts.push("无回答".into());
    }
    if !turn.changes.is_empty() {
        parts.push(format!("{} 个文件改动", turn.changes.iter().map(|c| c.path.as_str()).collect::<HashSet<_>>().len()));
    }
    FoldScope { summary, detail: parts.join(" · ") }
}

/// 与 Kettu `_8` 同口径：去掉闭合围栏前末尾一个换行后统计行数，折叠时截到第 7 行末尾（含换行）。
fn code_preview(code: &str) -> (usize, usize, &str) {
    let body = code.strip_suffix("\r\n").or_else(|| code.strip_suffix('\n')).unwrap_or(code);
    let line_count = if body.is_empty() { 1 } else { body.split('\n').count() };
    if line_count <= FOLDED_LINES {
        return (line_count, 0, code);
    }
    let cut = code
        .match_indices('\n')
        .nth(FOLDED_LINES - 1)
        .map_or(code.len(), |(at, _)| at + 1);
    (line_count, line_count - FOLDED_LINES, &code[..cut])
}

/// 第 `page` 页在代码里的字节范围：每页 `size` 行，末页到块尾。
fn page_bounds(code: &str, page: usize, size: usize) -> std::ops::Range<usize> {
    let from = page * size;
    let to = from + size;
    let mut start = 0;
    let mut end = code.len();
    let mut line = 0;
    for (at, _) in code.match_indices('\n') {
        line += 1;
        if line == from {
            start = at + 1;
        }
        if line >= to {
            end = at + 1;
            break;
        }
    }
    start..end.max(start)
}

/// 超过 20 个逻辑行的代码块键，供「全部展开」只在点击时展开已有块。
fn long_block_keys(turn: usize, answer: bool, text: &str) -> Vec<(usize, bool, usize)> {
    let mut keys = Vec::new();
    let mut cursor = 0;
    while let Some(block) = next_block(&text[cursor..]) {
        if block.closed && code_preview(block.code).0 > FOLD_OVER {
            keys.push((turn, answer, cursor + block.before.len()));
        }
        cursor += block.consumed;
    }
    keys
}

struct Block<'a> {
    before: &'a str,
    language: &'a str,
    code: &'a str,
    // 代码正文在宿主切片里的起始字节偏移（在开围栏行之后）。
    code_start: usize,
    consumed: usize,
    closed: bool,
}

/// 扫描行首反引号或波浪线围栏。直接借用原文切片，保留缩进和换行；
/// 流式未闭合时先显示已收到的部分，后续追加不改变该块的折叠键。
fn next_block(text: &str) -> Option<Block<'_>> {
    let mut offset = 0;
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let start = offset;
        offset += line.len();
        let left = line.trim_start_matches(' ');
        if line.len() - left.len() > 3 || !(left.starts_with("```") || left.starts_with("~~~")) {
            continue;
        }
        let marker = left.as_bytes()[0] as char;
        let info = left.trim_start_matches(marker);
        if marker == '`' && info.contains('`') {
            continue;
        }
        let width = left.len() - info.len();
        let body = offset;
        let mut end = text.len();
        let mut closed = false;
        for candidate in lines {
            let pos = offset;
            offset += candidate.len();
            let stripped = candidate.trim_start_matches(' ');
            let rest = stripped.trim_start_matches(marker);
            if candidate.len() - stripped.len() <= 3
                && stripped.len() - rest.len() >= width
                && rest.trim().is_empty()
            {
                end = pos;
                closed = true;
                break;
            }
        }
        return Some(Block {
            before: &text[..start],
            language: info
                .split_whitespace()
                .next()
                .filter(|s| s.len() <= 24)
                .unwrap_or("代码"),
            code: &text[body..end],
            code_start: body,
            consumed: offset,
            closed,
        });
    }
    None
}

/// 流式正文按顶层块分块渲染：块按到达顺序各自淡入，已落定的块不再重播。
/// 只在 `live` 且主题开启动画时调用；切分与间距规则和 `markdown.rs` 的顶层块一致，
/// 因此流式结束切回整体渲染时位置不跳。
fn prose_blocks_live(
    ui: &mut Ui<'_>,
    cache: &mut markdown::Typeset,
    turn: usize,
    answer: bool,
    offset: usize,
    text: &str,
    marks: &[markdown::Mark],
    fade: bool,
    base: f32,
    reveal: bool,
) {
    // 只有换词/换命中那一帧需要按顶层块定位当前命中所在的段落。
    let target = if reveal {
        marks.iter().find_map(|(start, _, active)| active.then_some(*start))
    } else {
        None
    };
    if !fade && target.is_none() {
        markdown::prose_marked(ui, cache, text, marks);
        return;
    }
    let groups = prose_chunks(text, base);
    if groups.is_empty() {
        return;
    }
    let target_group = target.map(|at| {
        groups
            .iter()
            .position(|group| at >= group.start && at < group.end)
            .or_else(|| groups.iter().rposition(|group| group.start <= at))
            .unwrap_or(0)
    });
    // 整个正文仍是外层回答栏里的一个子项，避免外层 gap 插进段落之间。
    ui.column().w_fill().gap(0).children(|ui| {
        for (n, group) in groups.iter().enumerate() {
            let abs = offset + group.start;
            let key = (turn, answer, abs);
            ui.key(key, |ui| {
                let shown = if fade { fade_shown(ui) } else { 1.0 };
                let mut column = ui.column().w_fill().gap(0).pt(group.gap);
                if fade {
                    column = column.opacity(shown).translate(0, -4.0 * (1.0 - shown));
                }
                let (_, response) = column.children_with_response(|ui| {
                    markdown::prose_marked(
                        ui,
                        cache,
                        &text[group.start..group.end],
                        &markdown::block_marks(marks, group.start, group.end),
                    );
                });
                if target_group == Some(n) {
                    ui.scroll_into_view(&response);
                }
            });
        }
    });
}

/// 取一个关键块的淡入进度（0–1）。`ui.reveal` 为新键从 0 缓动到 1 并自动请求重绘，
/// 真正落定后不再请求重绘；没有动画也不留常驻状态。
fn fade_shown(ui: &mut Ui<'_>) -> f32 {
    let mut shown = 0.0;
    let _ = ui.reveal("fade", true).children(|_, value| shown = value);
    shown
}

struct ProseChunk {
    start: usize,
    end: usize,
    gap: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProseKind {
    Paragraph,
    Heading,
    Item,
    Quote,
    Divider,
    Footnote,
    Image,
    Other,
}

/// 按与 `markdown::parse_prose` 相同的顶层块边界切词：单行块独立成块，段落的连续
/// 普通行合为一块，`<details>` 内不切；返回相对文本的字节范围与块前间距。
fn prose_chunks(text: &str, base: f32) -> Vec<ProseChunk> {
    let mut chunks = Vec::new();
    let mut current: Option<(usize, usize, ProseKind, f32)> = None;
    let mut pending_blank = false;
    let mut prev_single = false;
    let mut after_details = false;
    let mut details = 0usize;
    let mut offset = 0usize;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let trimmed = raw.trim();
        // 去掉块尾换行，保证同一段落在围栏出现前后传给排版器的切片字节一致。
        let content_end = start + raw.trim_end_matches(['\r', '\n']).len();
        if trimmed.is_empty() {
            if details == 0 && current.is_some() {
                pending_blank = true;
            }
            continue;
        }
        let opens = trimmed.starts_with("<details") && trimmed.ends_with('>');
        let closes = trimmed.starts_with("</details");
        if details == 0 && closes {
            // 围栏把 `<details>` 拆到不同块时，孤立的闭合行在原解析器里被跳过。
            if current.is_some() {
                pending_blank = true;
            }
            prev_single = false;
            after_details = false;
            continue;
        }
        let kind = if opens && details == 0 {
            ProseKind::Other
        } else {
            prose_line_kind(raw)
        };
        let starts_block = opens
            || matches!(
                kind,
                ProseKind::Heading
                    | ProseKind::Item
                    | ProseKind::Quote
                    | ProseKind::Divider
                    | ProseKind::Footnote
                    | ProseKind::Image
            );
        if details == 0
            && current.is_some()
            && (pending_blank || prev_single || after_details || starts_block)
        {
            let (from, to, last, gap) = current.take().unwrap();
            chunks.push(ProseChunk {
                start: from,
                end: to,
                gap,
            });
            current = Some((start, content_end, kind, prose_gap(last, kind, base)));
        } else if let Some((_, to, last, _)) = current.as_mut() {
            *to = content_end;
            if details == 0 {
                *last = kind;
            }
        } else {
            current = Some((start, content_end, kind, 0.0));
        }
        pending_blank = false;
        if opens {
            details += 1;
        }
        if closes {
            details = details.saturating_sub(1);
        }
        let closed_top = closes && details == 0;
        prev_single = details == 0
            && !opens
            && !closed_top
            && matches!(
                kind,
                ProseKind::Heading
                    | ProseKind::Item
                    | ProseKind::Quote
                    | ProseKind::Divider
                    | ProseKind::Footnote
                    | ProseKind::Image
            );
        after_details = closed_top;
    }
    if let Some((start, end, _, gap)) = current {
        chunks.push(ProseChunk { start, end, gap });
    }
    chunks
}

/// 与 `markdown::block_gap` 同口径的顶层块间距；只用于流式分块之间的间距。
fn prose_gap(prev: ProseKind, next: ProseKind, base: f32) -> f32 {
    match next {
        ProseKind::Heading | ProseKind::Divider => base * 1.5,
        ProseKind::Footnote => base * 0.25,
        _ => match prev {
            ProseKind::Divider => base * 1.5,
            ProseKind::Item if next == ProseKind::Item => base * 0.25,
            _ => base,
        },
    }
}

fn prose_line_kind(raw: &str) -> ProseKind {
    let line = raw.trim_end_matches(['\r', '\n']);
    if prose_image(line) {
        return ProseKind::Image;
    }
    if prose_footnote(line) {
        return ProseKind::Footnote;
    }
    let left = line.trim_start_matches(' ');
    if line.len() - left.len() > 3 {
        return ProseKind::Paragraph;
    }
    let title = left.trim_start_matches('#');
    let level = left.len() - title.len();
    if (1..=6).contains(&level) && title.starts_with(char::is_whitespace) {
        return ProseKind::Heading;
    }
    if left.starts_with('>') {
        return ProseKind::Quote;
    }
    if prose_divider(left) {
        return ProseKind::Divider;
    }
    if let Some((marker, _)) = left.split_once(char::is_whitespace) {
        if matches!(marker, "-" | "+" | "*") {
            return ProseKind::Item;
        }
        if let Some(n) = marker.strip_suffix(['.', ')'])
            && (1..=9).contains(&n.len())
            && n.bytes().all(|b| b.is_ascii_digit())
        {
            return ProseKind::Item;
        }
    }
    ProseKind::Paragraph
}

fn prose_divider(text: &str) -> bool {
    let mut marks = text.chars().filter(|c| !matches!(c, ' ' | '\t'));
    let Some(first) = marks.next() else {
        return false;
    };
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

fn prose_footnote(line: &str) -> bool {
    let left = line.trim_start();
    let Some(tail) = left.strip_prefix("[^") else {
        return false;
    };
    let Some(close) = tail.find(']') else {
        return false;
    };
    left.get(2 + close..)
        .is_some_and(|rest| rest.starts_with("]:"))
}

fn prose_image(line: &str) -> bool {
    let left = line.trim_start();
    let Some(rest) = left.strip_prefix("![") else { return false };
    let Some((_, after)) = rest.split_once(']') else { return false };
    let Some(after) = after.strip_prefix('(') else { return false };
    let Some((path, tail)) = after.split_once(')') else { return false };
    !path.is_empty() && tail.trim().is_empty()
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    #[test]
    fn usage_segments_split_and_skip_zero_segments() {
        assert_eq!(
            usage_segments(100, 40, 60, 10),
            vec![
                (UsageSegment::CacheRead, 60),
                (UsageSegment::Input, 30),
                (UsageSegment::Output, 40),
                (UsageSegment::CacheWrite, 10),
            ]
        );
        // 0 值不占分段，全 0 时为空。
        assert_eq!(
            usage_segments(10, 5, 0, 0),
            vec![(UsageSegment::Input, 10), (UsageSegment::Output, 5)]
        );
        assert!(usage_segments(0, 0, 0, 0).is_empty());
        // 缓存计数超过总输入时按总输入截断，分段之和仍等于 input + output。
        let clamped = usage_segments(50, 7, 80, 30);
        let sum: u64 = clamped.iter().map(|(_, tokens)| *tokens).sum();
        assert_eq!(sum, 57);
        assert!(clamped.iter().all(|(segment, _)| *segment != UsageSegment::Input));
    }

    #[test]
    fn capsule_label_shows_speed_total_and_cost() {
        let label = capsule_label(1000, 200, 4000, Some(0.0123));
        assert_eq!(label, "50.0 tokens/s · 1200 Token · $0.0123");
        assert_eq!(capsule_label(1000, 200, 0, None), "— tokens/s · 1200 Token");
        assert_eq!(capsule_label(10, 1000, 1000, Some(2.5)), "1000 tokens/s · 1010 Token · $2.50");
        assert_eq!(cost_text(Some(f64::NAN)), None);
        assert_eq!(cost_text(Some(-1.0)), None);
    }

    #[test]
    fn detail_text_lists_clamped_split_and_context() {
        let metrics = super::super::Metrics {
            input: Some(100),
            output: Some(40),
            cache_read: Some(60),
            cache_write: Some(10),
            context_used: Some(1200),
            context_limit: Some(4000),
            mcp: 2,
            requests: None,
            cost: None,
        };
        let text = metrics.detail_text(100, 40);
        assert!(text.contains("输入 100（缓存读 60、未命中 30、写入 10）"));
        assert!(text.contains("输出 40"));
        assert!(text.contains("缓存命中率 60.0%"));
        assert!(text.contains("上下文 1200/4000"));
        assert!(text.contains("MCP 2"));
    }
}

/// 离屏渲染一次 `Change::show`，返回上下文与离屏目标，供并排差异用例检查节点与像素。
#[cfg(test)]
fn render_change(
    change: super::Change,
    width: f32,
    height: f32,
) -> (cpui::Context, cpui::Offscreen) {
    struct DiffApp {
        change: super::Change,
    }
    impl cpui::App for DiffApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column()
                .w_fill()
                .h_fill()
                .p(12)
                .children(|ui| self.change.show(ui));
        }
    }
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(width, height, 1.0).unwrap();
    let mut app = DiffApp { change };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    (ctx, target)
}

#[test]
fn change_diff_renders_paired_columns_with_word_marks() {
    let change = super::Change {
        path: "src/price.rs".into(),
        start: 4,
        before: "let total = price + 1;\nkeep me;".into(),
        after: "let total = price * 1;\nkeep me;\nextra".into(),
        truncated: true,
    };
    let (ctx, target) = render_change(change, 760.0, 420.0);
    let snap = target.snapshot();
    let tree = ctx.accessibility();
    let rect = |value: &str| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.value() == Some(value) || node.label() == Some(value))
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("缺少节点 {value}"))
    };
    // 同一索引的旧行与新行并排：同一水平线，新文在右。
    let (old, new) = (rect("4 −"), rect("4 +"));
    assert!(
        (old.y0 - new.y0).abs() < 1.0,
        "同一索引应同高：old {old:?} new {new:?}"
    );
    assert!(new.x0 > old.x1, "新文应在右侧：old {old:?} new {new:?}");
    // 行数不等的一侧留空：第 6 行只有新文。
    assert!(rect("6 +").x0 > old.x1);
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.value() == Some("6 −"))
    );
    // 未改动的行两侧都显示，截断提示保留。
    assert_eq!(
        tree.nodes
            .iter()
            .filter(|(_, node)| node.value() == Some("keep me;"))
            .count(),
        2
    );
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.value() == Some("部分差异") || node.label() == Some("部分差异"))
    );
    // 逐词着色：改动的 `+`/`*` 底色比整格底色更重，整格本身仍分红绿。
    let row_y =
        ((rect("let total = price + 1;").y0 + rect("let total = price + 1;").y1) / 2.) as usize;
    let pixel = |x: usize, y: usize| {
        let [_, r, g, b] = snap.pixels[y * snap.width as usize + x].to_be_bytes();
        (r as i32 - g as i32, g as i32 - r as i32)
    };
    let tinted = |from: f64, to: f64, red: bool, floor: i32| {
        (from as usize..to as usize).any(|x| {
            (row_y.saturating_sub(1)..=row_y + 1).any(|y| {
                let (r_minus_g, g_minus_r) = pixel(x, y);
                (if red { r_minus_g } else { g_minus_r }) > floor
            })
        })
    };
    let old_line = rect("let total = price + 1;");
    let new_line = rect("let total = price * 1;");
    assert!(pixel(old.x0 as usize - 4, row_y).0 > 5, "原文格应带红底");
    assert!(tinted(old_line.x0, old_line.x1, true, 38), "原文应逐词标红");
    assert!(
        tinted(new_line.x0, new_line.x1, false, 28),
        "新文应逐词标绿"
    );
}

#[test]
fn change_diff_stacks_sides_when_area_is_narrow() {
    let change = super::Change {
        path: "src/price.rs".into(),
        start: 4,
        before: "let total = price + 1;".into(),
        after: "let total = price * 1;".into(),
        truncated: false,
    };
    let (ctx, _target) = render_change(change, 300.0, 300.0);
    let tree = ctx.accessibility();
    let rect = |value: &str| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.value() == Some(value) || node.label() == Some(value))
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("缺少节点 {value}"))
    };
    let (old, new) = (rect("4 −"), rect("4 +"));
    // 分不开两列时新文整段落到原文下方，两段左对齐。
    assert!(
        new.y0 >= old.y1 - 0.5,
        "窄宽度应上下分段：old {old:?} new {new:?}"
    );
    assert!(
        (new.x0 - old.x0).abs() < 1.0,
        "两段应左对齐：old {old:?} new {new:?}"
    );
}

#[test]
fn details_with_inner_code_fence_keeps_markup_out_of_the_message_text() {
    struct BodyApp {
        view: View,
    }
    impl cpui::App for BodyApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(420).h_fill().p(12).children(|ui| {
                self.view.body(
                    ui,
                    0,
                    true,
                    "结论如下。\n<details open>\n<summary>展开步骤</summary>\n\n先读配置。\n```bash\nls -l\n```\n再看输出。\n</details>\n尾部正文\n",
                    &[],
                    false,
                    false,
                );
            });
        }
    }
    let mut app = BodyApp { view: View::default() };
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(420.0, 1200.0, 1.0).unwrap();
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let all: String = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.value().or_else(|| node.label()))
        .collect::<Vec<_>>()
        .join("\n");
    for expected in ["结论如下。", "展开步骤", "先读配置。", "ls -l", "再看输出。", "尾部正文"] {
        assert!(all.contains(expected), "缺少内容 {expected}：{all}");
    }
    for raw in ["</details>", "<summary>", "```"] {
        assert!(!all.contains(raw), "不应显示原始标记 {raw}：{all}");
    }
}

#[test]
#[ignore = "生成 target/verification/phase11/markdown-{light,dark}.png 离屏截图"]
fn markdown_elements_snapshot_light_and_dark() {
    struct SnapshotApp {
        view: View,
        text: String,
    }
    impl cpui::App for SnapshotApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w_fill().h_fill().children(|ui| {
                let text = self.text.clone();
                // 与回答栏一致：正文分段落之间由外层 gap 提供间距。
                ui.column().w(720).p(14).gap(9).children(|ui| self.view.body(ui, 0, true, &text, &[], false, false));
            });
        }
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase11");
    std::fs::create_dir_all(&dir).unwrap();
    let sample = cpui_render::png::encode(640, 360, &[70, 130, 180, 255].repeat(640 * 360));
    let shot = dir.join("sample.png");
    std::fs::write(&shot, &sample).unwrap();
    let text = "# 排版复核\n正文有 ~~删除线~~、==高亮==、**加粗** 与 `行内代码`，链接[文档](https://example.com/a-b-c)。\n\n<details open>\n<summary>折叠步骤</summary>\n\n- 第一步：解析\n- 第二步：排版\n</details>\n\n脚注引用[^1]。\n\n[^1]: 定义在这里。\n\n| 一 | 二 | 三 | 四 | 五 |\n|:--|:--|:--|:--|:--|\n| a1 | b1 | c1 | d1 | e1 |\n| a2 | b2 | c2 | d2 | e2 |\n\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n".to_string()
        + &format!("\n![示意图]({})\n", shot.display());
    for (name, mut theme) in [("light", cpui::Theme::light()), ("dark", cpui::Theme::dark())] {
        theme.motion = 0.0;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(760.0, 1000.0, 1.0).unwrap();
        let mut app = SnapshotApp { view: View::default(), text: text.clone() };
        // 图片在后台解码，等到真正画出来再截图。
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            ctx.frame(&mut target, &mut app);
            let drawn = ctx
                .accessibility()
                .nodes
                .iter()
                .any(|(_, node)| node.role() == Role::Image && node.bounds().is_some());
            if drawn || std::time::Instant::now() > deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        ctx.frame(&mut target, &mut app);
        let snap = target.snapshot();
        let rgba: Vec<u8> = snap
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        let path = dir.join(format!("markdown-{name}.png"));
        std::fs::write(&path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
        println!("截图已写入 {}", path.display());
    }
}

#[test]
fn code_block_shows_language_label_on_the_right_with_copy_action() {
    struct CodeApp {
        view: View,
        text: &'static str,
    }
    impl cpui::App for CodeApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let text = self.text;
            ui.column().w(420).h_fill().p(12).children(|ui| {
                self.view.body(ui, 0, true, text, &[], false, false);
            });
        }
    }
    // 已知语言显示规范化名称，未知语言保留围栏原文。
    const TEXT: &str = "```ts
const a = 1;
```

```foobar
x
```
";
    let mut app = CodeApp { view: View::default(), text: TEXT };
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(420.0, 400.0, 1.0).unwrap();
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let tree = ctx.accessibility();
    let bounds = |value: &str| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.value() == Some(value) || node.label() == Some(value))
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("缺少节点 {value}"))
    };
    let lines = bounds("1 行");
    let known = bounds("TypeScript");
    let unknown = bounds("foobar");
    // 语言标签落在顶栏右侧：行数在左、语言在右。
    assert!(known.x0 > lines.x0, "语言标签应在行数右侧：known {known:?} lines {lines:?}");
    assert!(unknown.x0 > lines.x0, "未知语言同样靠右：unknown {unknown:?}");
    // 复制入口仍以纯文本复制整段代码，无障碍名不变。
    let copy = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some("复制代码块"))
        .count();
    assert_eq!(copy, 2, "每个代码块都应有一个复制入口：{copy}");
}

#[test]
fn fences_preserve_raw_content_and_accept_streaming_tail() {
    let input = "前言 `a`\r\n````rust\r\n  第一行\r\n```\r\n````\r\n正文\n~~~py\n  print(2)";
    let first = next_block(input).unwrap();
    assert_eq!(first.before, "前言 `a`\r\n");
    assert_eq!(first.language, "rust");
    assert_eq!(first.code, "  第一行\r\n```\r\n");
    let second = next_block(&input[first.consumed..]).unwrap();
    assert_eq!(second.before, "正文\n");
    assert_eq!(second.code, "  print(2)");
    assert_eq!(first.consumed + second.consumed, input.len());
    assert!(next_block("```单行```\n    ```\n").is_none());
}

#[cfg(test)]
fn sample_turn(question: &str, answer: &str) -> Turn {
    Turn { question: question.into(), answer: answer.into(), ..Default::default() }
}

#[test]
fn transcript_plain_text_strips_markdown_and_keeps_turn_order() {
    let turns = vec![
        sample_turn(
            "**重点** 问题",
            "# 标题\n**回答** 与 `行内代码`\n\n```rust\nlet x = *p;\n```\n\n详见[文档](https://example.com/a)",
        ),
        sample_turn("", "只有回答"),
        sample_turn("只有问题", "  \n\n"),
        sample_turn("> 引用\n- [x] 已完成\n- 待办", ""),
        sample_turn("   ", ""),
        sample_turn("单个 * 星号与 ~~ 未闭合", ""),
    ];
    let text = transcript_plain_text(&turns);
    let expected = "我：\n重点 问题\n\nAgent：\n标题\n回答 与 行内代码\n\nlet x = *p;\n\n详见文档 (https://example.com/a)\n\nAgent：\n只有回答\n\n我：\n只有问题\n\n我：\n引用\n☑ 已完成\n• 待办\n\n我：\n单个 * 星号与 ~~ 未闭合";
    assert_eq!(text, expected);
    for raw in ["**", "```", "`", "](", "##", "[x]"] {
        assert!(!text.contains(raw), "纯文本不应包含标记 {raw}：{text}");
    }
    assert!(text.contains("let x = *p;"), "代码里的星号要保留：{text}");
    // 没有任何问答时不输出分段。
    assert!(transcript_plain_text(&[]).is_empty());
    assert!(transcript_plain_text(&[sample_turn(" ", "\n")]).is_empty());
}

#[test]
fn transcript_plain_text_follows_renderer_literal_rules() {
    // 渲染侧不解析反斜杠转义，引用行也不递归解析列表标记，未成块的 `<details` 按字面保留。
    let turns = vec![
        sample_turn("a \\*b\\* c", "> - [x] 完成"),
        sample_turn("<details 说明文案\n保留这一行", "<details> 普通文字"),
    ];
    assert_eq!(
        transcript_plain_text(&turns),
        "我：\na \\b\\ c\n\nAgent：\n- [x] 完成\n\n我：\n<details 说明文案\n保留这一行\n\nAgent：\n<details> 普通文字"
    );
}

#[test]
fn transcript_plain_text_keeps_leading_code_indentation() {
    let turns = vec![sample_turn("", "```rust\n    fn main() {}\n```")];
    assert_eq!(transcript_plain_text(&turns), "Agent：\n    fn main() {}");
}

#[test]
fn transcript_plain_text_serializes_block_kinds_like_the_renderer() {
    let turns = vec![sample_turn(
        "> 引用 **粗体**\n\n| 名称 | 值 |\n| --- | --- |\n| a | `b` |\n\n<details open>\n<summary>折叠步骤</summary>\n\n先读配置\n</details>\n\n![图示](/tmp/a.png)\n\n[^1]: 脚注内容",
        "正文[^1]",
    )];
    assert_eq!(
        transcript_plain_text(&turns),
        "我：\n引用 粗体\n\n名称  值\na  b\n\n折叠步骤\n\n先读配置\n\n图示\n\n[1] 脚注内容\n\nAgent：\n正文[1]"
    );
}

#[test]
fn transcript_copy_button_copies_the_whole_conversation_plain_text() {
    struct CopyApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
    }
    impl cpui::App for CopyApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (view, turns, draft, pictures, thumbs, db) = (
                &mut self.view,
                &self.turns,
                &mut self.draft,
                &mut self.pictures,
                &mut self.thumbs,
                &self.db,
            );
            ui.column().w(600.).h(360.).p(8).children(|ui| {
                view.show(ui, turns, draft, pictures, thumbs, db, super::Expand::default(), None, "/tmp", None);
            });
        }
    }
    use cpui::accesskit::{Action, ActionRequest, TreeId};
    let turns = vec![
        sample_turn("**第一问**", "第一答\n\n[链接](https://example.com)"),
        sample_turn("第二问", ""),
    ];
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(600.0, 360.0, 1.0).unwrap();
    let mut app = CopyApp {
        view: View::default(),
        turns: turns.clone(),
        draft: String::new(),
        pictures: pictures::Pictures::default(),
        thumbs: pictures::Thumbs::default(),
        db: rusqlite::Connection::open_in_memory().unwrap(),
    };
    for _ in 0..2 {
        ctx.frame(&mut target, &mut app);
    }
    let buttons: Vec<_> = ctx
        .accessibility()
        .nodes
        .into_iter()
        .filter(|(_, node)| {
            node.role() == Role::Button
                && (node.label() == Some("复制整段对话") || node.value() == Some("复制整段对话"))
        })
        .collect();
    assert_eq!(buttons.len(), 1, "整段对话复制只应有一个可见入口：{}", accessibility_text(&ctx));
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: buttons[0].0,
        data: None,
    }));
    let copied = ctx.frame(&mut target, &mut app).clipboard.expect("点击后应写入剪贴板");
    assert_eq!(
        copied,
        "我：\n第一问\n\nAgent：\n第一答\n\n链接 (https://example.com)\n\n我：\n第二问"
    );
}

#[test]
fn transcript_context_menu_copies_on_blank_area_and_keeps_text_selection_menu() {
    struct MenuApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
    }
    impl cpui::App for MenuApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (view, turns, draft, pictures, thumbs, db) = (
                &mut self.view,
                &self.turns,
                &mut self.draft,
                &mut self.pictures,
                &mut self.thumbs,
                &self.db,
            );
            ui.column().w(600.).h(360.).p(8).children(|ui| {
                view.show(ui, turns, draft, pictures, thumbs, db, super::Expand::default(), None, "/tmp", None);
            });
        }
    }
    use cpui::accesskit::Role;
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(600.0, 360.0, 1.0).unwrap();
    let mut app = MenuApp {
        view: View::default(),
        turns: vec![sample_turn("**第一个问题**", "回答正文")],
        draft: String::new(),
        pictures: pictures::Pictures::default(),
        thumbs: pictures::Thumbs::default(),
        db: rusqlite::Connection::open_in_memory().unwrap(),
    };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let header = ctx
        .accessibility()
        .nodes
        .into_iter()
        .find(|(_, node)| node.label() == Some("收起第 1 轮消息") || node.label() == Some("第 1 轮"))
        .and_then(|(_, node)| node.bounds())
        .expect("应能定位本轮标题控件");
    // 标题右侧的空白属于轮次容器，不是文字选区控件。
    let blank = ((header.x1 + 24.0) as f32, ((header.y0 + header.y1) / 2.) as f32);
    secondary_click(&mut ctx, &mut target, &mut app, blank);
    let menu_labels: Vec<String> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::MenuItem)
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    assert!(menu_labels.contains(&"复制问题".to_owned()), "右键菜单缺少复制问题：{menu_labels:?}");
    assert!(menu_labels.contains(&"复制回答".to_owned()), "右键菜单缺少复制回答：{menu_labels:?}");
    assert!(menu_labels.contains(&"复制整段对话".to_owned()), "右键菜单缺少整段复制：{menu_labels:?}");
    let item = ctx
        .accessibility()
        .nodes
        .into_iter()
        .find(|(_, node)| node.role() == Role::MenuItem && node.label() == Some("复制整段对话"))
        .and_then(|(_, node)| node.bounds())
        .expect("应能定位整段复制菜单项");
    let point = (((item.x0 + item.x1) / 2.) as f32, ((item.y0 + item.y1) / 2.) as f32);
    let copied = click_point(&mut ctx, &mut target, &mut app, point).expect("点击菜单项应写入剪贴板");
    assert_eq!(copied, "我：\n第一个问题\n\nAgent：\n回答正文");

    // 文字选区右键仍由 CPUI 自己的编辑菜单接管，不被本轮菜单替换。
    let answer = node_bounds(&ctx, "回答正文").expect("应能定位回答文字");
    let on_text = (((answer.x0 + answer.x1) / 2.) as f32, ((answer.y0 + answer.y1) / 2.) as f32);
    secondary_click(&mut ctx, &mut target, &mut app, on_text);
    let text_menu: Vec<String> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter(|(_, node)| node.role() == Role::MenuItem)
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    assert!(
        text_menu.iter().any(|label| label == "Copy" || label == "Select All" || label == "复制" || label == "全选"),
        "文字右键应保留选区菜单：{text_menu:?}"
    );
    assert!(
        !text_menu.iter().any(|label| label == "复制问题" || label == "复制回答" || label == "复制整段对话"),
        "文字右键不应弹出本轮菜单：{text_menu:?}"
    );
}

#[cfg(test)]
fn secondary_click(
    ctx: &mut cpui::Context,
    target: &mut cpui::Offscreen,
    app: &mut impl cpui::App,
    point: (f32, f32),
) {
    ctx.input.pointer = Some(point);
    ctx.frame(target, app);
    ctx.input.secondary = true;
    ctx.frame(target, app);
    ctx.input.secondary = false;
    ctx.frame(target, app);
}

#[cfg(test)]
fn click_point(
    ctx: &mut cpui::Context,
    target: &mut cpui::Offscreen,
    app: &mut impl cpui::App,
    point: (f32, f32),
) -> Option<String> {
    let mut clipboard = None;
    ctx.input.pointer = Some(point);
    if let Some(text) = ctx.frame(target, app).clipboard {
        clipboard = Some(text);
    }
    ctx.input.pressed = true;
    if let Some(text) = ctx.frame(target, app).clipboard {
        clipboard = Some(text);
    }
    ctx.input.pressed = false;
    ctx.input.released = true;
    if let Some(text) = ctx.frame(target, app).clipboard {
        clipboard = Some(text);
    }
    ctx.input.released = false;
    ctx.input.pointer = None;
    if let Some(text) = ctx.frame(target, app).clipboard {
        clipboard = Some(text);
    }
    clipboard
}

#[cfg(test)]
fn accessibility_text(ctx: &cpui::Context) -> String {
    ctx.accessibility()
        .nodes
        .iter()
        .filter_map(|(_, node)| node.value().or_else(|| node.label()))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
fn node_bounds(ctx: &cpui::Context, label: &str) -> Option<cpui::accesskit::Rect> {
    ctx.accessibility()
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(label) || node.value() == Some(label))
        .and_then(|(_, node)| node.bounds())
}

#[cfg(test)]
fn text_bounds_containing(ctx: &cpui::Context, needle: &str) -> Option<cpui::accesskit::Rect> {
    ctx.accessibility()
        .nodes
        .iter()
        .find_map(|(_, node)| {
            let hit = node.label().is_some_and(|text| text.contains(needle))
                || node.value().is_some_and(|text| text.contains(needle));
            hit.then(|| node.bounds()).flatten()
        })
}

#[cfg(test)]
fn pointer_click(
    ctx: &mut cpui::Context,
    target: &mut cpui::Offscreen,
    app: &mut impl cpui::App,
    at: cpui::accesskit::Rect,
) {
    let point = (((at.x0 + at.x1) / 2.) as f32, ((at.y0 + at.y1) / 2.) as f32);
    ctx.input.pointer = Some(point);
    ctx.frame(target, app);
    ctx.input.pressed = true;
    ctx.frame(target, app);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.frame(target, app);
    ctx.input.released = false;
    ctx.input.pointer = None;
    ctx.frame(target, app);
}

#[cfg(test)]
fn click_label(ctx: &mut cpui::Context, target: &mut cpui::Offscreen, app: &mut impl cpui::App, label: &str) {
    use cpui::accesskit::{Action, ActionRequest, TreeId};
    let id = ctx
        .accessibility()
        .nodes
        .into_iter()
        .find_map(|(id, node)| {
            (node.role() == Role::Button && (node.label() == Some(label) || node.value() == Some(label)))
                .then_some(id)
        })
        .unwrap_or_else(|| panic!("找不到按钮 {label:?}：{}", accessibility_text(ctx)));
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    }));
    ctx.frame(target, app);
    ctx.frame(target, app);
}

#[test]
fn find_hits_are_case_insensitive_ordered_and_stay_within_a_line() {
    // 提问在前、回答在后；同一轮多处命中重复出现，跨行片段不算命中。
    let turns = vec![
        sample_turn("Alpha 标题", "alpha 正文 ALPHA\nalpha"),
        sample_turn("无关问题", "没有命中"),
        sample_turn("再看 alpha", ""),
    ];
    assert_eq!(find_hits(&turns, "alpha"), vec![0, 0, 0, 0, 2]);
    assert_eq!(find_hits(&turns, "ALPHA"), vec![0, 0, 0, 0, 2]);
    assert!(find_hits(&turns, "").is_empty());
    assert!(find_hits(&turns, "beta").is_empty());
    // 命中不跨行：需要跨换行才能拼出的词不算。
    let lines = vec![sample_turn("foo\nbar", "")];
    assert!(find_hits(&lines, "o\nb").is_empty());
    assert_eq!(find_hits(&lines, "bar"), vec![0]);
    // 区间落在原文上，且只有当前序号那一处标成当前命中。
    assert_eq!(find_ranges("aXa", "a"), vec![(0, 1), (2, 3)]);
    assert_eq!(find_marks("aXa", "a", 1, 2), vec![(0, 1, false), (2, 3, true)]);
}

#[test]
fn long_question_preview_uses_character_limit_and_preserves_unicode() {
    let question = format!("{}尾", "问".repeat(1024));
    let preview = question_prefix(&question, 1024);
    assert_eq!(preview.chars().count(), 1025);
    assert!(preview.ends_with('…'));
    assert_eq!(question_prefix("短问题", 1024), "短问题");
}

#[test]
fn outline_uses_first_question_line_truncated_to_forty_chars() {
    let long = "长".repeat(60);
    let turns = vec![
        sample_turn("", "回答"),
        sample_turn("## 标题 *重点*\n第二行", ""),
        sample_turn("1. 有序列表项", ""),
        sample_turn(&long, ""),
    ];
    let items = outline(&turns);
    assert_eq!(items.len(), 4);
    assert_eq!(items[0], (0, "第 1 轮".into()));
    assert_eq!(items[1], (1, "标题 重点".into()));
    assert_eq!(items[2], (2, "有序列表项".into()));
    let title = &items[3].1;
    assert_eq!(title.chars().count(), 41, "40 字后加省略号：{title}");
    assert!(title.ends_with('…'));
}

#[test]
fn tool_rows_parse_name_status_and_optional_elapsed() {
    let done = ToolRow::parse("Read · 已完成");
    assert_eq!((done.name, done.status, done.elapsed), ("Read", "已完成", None));
    assert_eq!(done.state, ToolState::Done);
    let timed = ToolRow::parse("Bash · 已完成 · 1.2s");
    assert_eq!(timed.elapsed, Some("1.2s"));
    assert_eq!(timed.state, ToolState::Done);
    assert_eq!(ToolRow::parse("Grep · 失败").state, ToolState::Failed);
    assert_eq!(ToolRow::parse("Edit · 执行中").state, ToolState::Running);
    let unknown = ToolRow::parse("WebSearch · 未执行");
    assert_eq!(unknown.state, ToolState::Unknown);
    assert_eq!(unknown.status, "未执行");
    // 旧记录只有名称时也不拆错位。
    let bare = ToolRow::parse("Read");
    assert_eq!((bare.name, bare.status), ("Read", ""));
    assert_eq!(bare.state, ToolState::Unknown);
}

#[test]
fn error_kinds_map_to_cards_and_copy_diagnosis_only_adds_the_title() {
    let cases = [
        ("403 额度不足：余额为 0", ErrorKind::Quota),
        ("request timeout after 120s", ErrorKind::Timeout),
        ("zsh: command not found: pi", ErrorKind::MissingCommand),
        ("鉴权失败：401 unauthorized", ErrorKind::Auth),
        ("模型返回了无法解析的结果", ErrorKind::Other),
    ];
    for (error, kind) in cases {
        assert_eq!(ErrorKind::of(error), kind, "{error}");
        let copy = error_diagnosis(kind, error);
        assert_eq!(copy, format!("{}\n{error}", kind.title()), "诊断只含分类与原文");
        assert!(!copy.contains("cwd") && !copy.contains("token") && !copy.contains("api_key"));
    }
    assert_eq!(ErrorKind::Other.title(), "请求失败");
    assert_eq!(ErrorKind::MissingCommand.advice(), "确认本机已安装该 Agent");
    assert_eq!(ErrorKind::Quota.advice(), "请充值或切换其他 provider");
}

#[test]
fn long_code_block_pages_by_two_hundred_lines_and_keeps_folding() {
    let code: String = (1..=250).map(|i| format!("line{i:04}\n")).collect();
    // 200 行边界：第 0 页到第 200 行，第 1 页只剩 50 行；末页到块尾。
    let first = page_bounds(&code, 0, PAGE_LINES);
    assert_eq!(code[first.clone()].lines().count(), 200);
    let second = page_bounds(&code, 1, PAGE_LINES);
    assert_eq!(second.end, code.len());
    assert_eq!(code[second.clone()].lines().count(), 50);
    assert!(code[second].starts_with("line0201"));
    assert_eq!(250usize.div_ceil(PAGE_LINES), 2);

    let text = format!("长代码如下：\n\n```rust\n{code}```\n");
    struct PageApp {
        view: View,
        text: String,
    }
    impl cpui::App for PageApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(640).h_fill().p(12).children(|ui| self.view.body(ui, 0, true, &self.text, &[], false, false));
        }
    }
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(640.0, 900.0, 1.0).unwrap();
    let mut app = PageApp { view: View::default(), text: text.clone() };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    // 折叠照旧生效：默认只预览前 7 行，也不显示页码。
    let folded = accessibility_text(&ctx);
    assert!(folded.contains("已折叠 · 预览前 7 行"), "{folded}");
    assert!(!folded.contains("第 1/2 页"), "{folded}");
    assert!(!folded.contains("line0250"), "{folded}");

    // 展开后只渲染当前页，页码显示第 1/2 页，其余行不进布局。
    for key in long_block_keys(0, true, &text) {
        app.view.code_folds.insert(key, false);
    }
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let page1 = accessibility_text(&ctx);
    assert!(page1.contains("第 1/2 页"), "{page1}");
    assert!(page1.contains("line0001") && page1.contains("line0200"), "{page1}");
    assert!(!page1.contains("line0201") && !page1.contains("line0250"), "{page1}");

    // 下一页只换页码，命中同一块的分页状态。
    click_label(&mut ctx, &mut target, &mut app, "下一页");
    let page2 = accessibility_text(&ctx);
    assert!(page2.contains("第 2/2 页"), "{page2}");
    assert!(page2.contains("line0201") && page2.contains("line0250"), "{page2}");
    assert!(!page2.contains("line0001"), "{page2}");
}

#[test]
fn outline_rail_needs_three_turns_and_reports_the_jumped_turn() {
    struct RailApp {
        view: View,
        turns: Vec<Turn>,
    }
    impl cpui::App for RailApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(320.).h(240.).p(12).children(|ui| {
                self.view.rail(ui, &self.turns);
            });
        }
    }
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut target = cpui::Offscreen::new(320.0, 240.0, 1.0).unwrap();

    // 两轮时没有可跳转的跨度，不画轨道。
    let mut ctx = cpui::Context::new(theme);
    let mut app = RailApp {
        view: View::default(),
        turns: vec![sample_turn("第一问", "答"), sample_turn("第二问", "答")],
    };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(node_bounds(&ctx, "跳到第 1 轮：第一问").is_none(), "两轮不应显示轨道");

    // 三轮时按轮次各一道刻度，点第三道把下标交给父模块。
    let mut ctx = cpui::Context::new(theme);
    let mut app = RailApp {
        view: View::default(),
        turns: vec![
            sample_turn("第一问", "答"),
            sample_turn("第二问", "答"),
            sample_turn("第三问", "答"),
        ],
    };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    app.view.active_turn = Some(1);
    ctx.frame(&mut target, &mut app);
    let third = node_bounds(&ctx, "跳到第 3 轮：第三问").expect("三轮应显示第三道刻度");
    assert!(app.view.run_jump.is_none());
    pointer_click(&mut ctx, &mut target, &mut app, third);
    assert_eq!(app.view.run_jump, Some(2));
}

#[cfg(test)]
fn tools_turn() -> Turn {
    let mut turn = sample_turn("看看工具调用", "");
    turn.tools = vec![
        "Read · 已完成".into(),
        "Bash · 失败".into(),
        "Edit · 执行中".into(),
        "WebSearch · 未执行".into(),
    ];
    // 卡片与「重试回答」并存：这里只验证卡片本身。
    turn.error = "额度不足：余额为 0，请充值后重试".into();
    turn
}

#[test]
fn tools_and_error_card_render_without_parameters_or_paths() {
    struct CardApp {
        view: View,
        turn: Turn,
        expanded: bool,
    }
    impl cpui::App for CardApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let expand = super::Expand { tools: self.expanded, ..Default::default() };
            ui.column().w(520).h_fill().p(12).gap(6).children(|ui| {
                self.view.records(ui, 0, &self.turn, false, expand);
                self.view.error_card(ui, 0, &self.turn.error);
            });
        }
    }
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(520.0, 600.0, 1.0).unwrap();
    // 折叠态：组标题只报次数，不铺开每条状态。
    let mut app = CardApp { view: View::default(), turn: tools_turn(), expanded: false };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let folded = accessibility_text(&ctx);
    assert!(folded.contains("调用了 4 次工具"), "{folded}");
    assert!(!folded.contains("Read"), "折叠时不应铺开工具行：{folded}");
    assert!(folded.contains("额度不足"), "{folded}");
    assert!(folded.contains("请充值或切换其他 provider"), "{folded}");
    assert!(!folded.contains("余额为 0"), "原文默认收起：{folded}");
    assert!(folded.contains("复制诊断") && folded.contains("展开错误原文"), "{folded}");

    // 展开组与原文：逐条状态可见，但只有名称与状态，没有参数与路径。
    let mut app = CardApp { view: View::default(), turn: tools_turn(), expanded: true };
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let expanded = accessibility_text(&ctx);
    for expected in ["Read", "已完成", "Bash", "失败", "Edit", "执行中", "WebSearch", "未执行"] {
        assert!(expanded.contains(expected), "缺少工具行内容 {expected}：{expanded}");
    }
    app.view.details.insert((0, "错误原文"), true);
    ctx.frame(&mut target, &mut app);
    let opened = accessibility_text(&ctx);
    assert!(opened.contains("余额为 0"), "展开后应显示原文：{opened}");
    assert!(opened.contains("收起错误原文"), "{opened}");
}

#[test]
#[ignore = "生成 target/verification/phase12/messages-{light,dark}.png 离屏截图"]
fn messages_snapshot_shows_find_rail_pages_tools_and_error_card() {
    struct SnapshotApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
        find: Option<Find<'static>>,
    }
    impl cpui::App for SnapshotApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (view, turns, draft, pictures, thumbs, db, find) = (
                &mut self.view,
                &self.turns,
                &mut self.draft,
                &mut self.pictures,
                &mut self.thumbs,
                &self.db,
                self.find.as_ref(),
            );
            ui.column().w(880).h_fill().p(16).children(|ui| {
                view.show(ui, turns, draft, pictures, thumbs, db, super::Expand::default(), None, "/tmp", find);
            });
        }
    }
    let code: String = (1..=250).map(|i| format!("let line{i:04} = {i};\n")).collect();
    let snapshot_turns = || {
        vec![
            sample_turn(
                "会话内查找怎么用？",
                "输入查找词后，正文与行内代码里的命中都会标底色，当前命中更深一点。\n\n链接与代码块不受影响：[文档](https://example.com)。\n",
            ),
            {
                let mut turn = tools_turn();
                turn.question = "工具调用和错误卡怎么显示？".into();
                turn.answer = "工具调用只显示名称与状态，不显示参数、路径与命令内容。".into();
                turn
            },
            sample_turn("渲染一段长代码", &format!("长代码按 200 行分页：\n\n```rust\n{code}```\n")),
        ]
    };
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase12");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, mut theme) in [("light", cpui::Theme::light()), ("dark", cpui::Theme::dark())] {
        theme.motion = 0.0;
        let mut ctx = cpui::Context::new(theme);
        // 一屏放下四轮与 200 行代码，滚到底后仍能同时看到高亮、工具行、错误卡与分页页码。
        let mut target = cpui::Offscreen::new(900.0, 5100.0, 1.0).unwrap();
        let turns = snapshot_turns();
        let mut view = View { active_turn: Some(2), ..Default::default() };
        // 展开长代码块，让分页页码与当前页真正出现在截图里。
        for key in long_block_keys(2, true, &turns[2].answer) {
            view.code_folds.insert(key, false);
        }
        view.details.insert((1, "工具调用"), true);
        let mut app = SnapshotApp {
            view,
            turns: snapshot_turns(),
            draft: String::new(),
            pictures: pictures::Pictures::default(),
            thumbs: pictures::Thumbs::default(),
            db: rusqlite::Connection::open_in_memory().unwrap(),
            find: Some(Find { query: "查找", active: 1, hits: None }),
        };
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        let snap = target.snapshot();
        let rgba: Vec<u8> = snap
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        let path = dir.join(format!("messages-{name}.png"));
        std::fs::write(&path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
        println!("截图已写入 {}", path.display());
    }
}

#[test]
fn follow_mode_smart_always_and_manual_differ_on_new_content() {
    struct FollowApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
        activity: Option<String>,
    }
    impl cpui::App for FollowApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(600.).h(400.).p(8).children(|ui| {
                self.view.show(
                    ui,
                    &self.turns,
                    &mut self.draft,
                    &mut self.pictures,
                    &mut self.thumbs,
                    &self.db,
                    super::Expand::default(),
                    self.activity.as_deref(),
                    "/tmp",
                    None,
                );
            });
        }
    }
    let long = "逐行正文。\n\n".repeat(12);
    let initial = || {
        (1..=4)
            .map(|n| sample_turn(&format!("第 {n} 轮的问题"), &format!("{long}标记 {n} 的正文收回。")))
            .collect::<Vec<_>>()
    };
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut target = cpui::Offscreen::new(600.0, 400.0, 1.0).unwrap();
    let frames = |ctx: &mut cpui::Context, target: &mut cpui::Offscreen, app: &mut FollowApp, n: usize| {
        for _ in 0..n {
            ctx.frame(target, app);
        }
    };
    // 鼠标滚轮上翻 240px：视口从底部离开，应出现「回到底部」。
    let wheel_up = |ctx: &mut cpui::Context, target: &mut cpui::Offscreen, app: &mut FollowApp| {
        ctx.input.pointer = Some((300., 250.));
        ctx.input.scroll = -240.;
        ctx.frame(target, app);
        ctx.input.scroll = 0.;
        ctx.frame(target, app);
        ctx.input.pointer = None;
    };
    let setup = |target: &mut cpui::Offscreen| {
        let mut ctx = cpui::Context::new(theme);
        let mut app = FollowApp {
            view: View::default(),
            turns: initial(),
            draft: String::new(),
            pictures: pictures::Pictures::default(),
            thumbs: pictures::Thumbs::default(),
            db: rusqlite::Connection::open_in_memory().unwrap(),
            activity: None,
        };
        frames(&mut ctx, target, &mut app, 3);
        (ctx, app)
    };

    // 智能：首次贴底；上翻后暂停；新内容不抢滚动；点「回到底部」后恢复跟随。
    crate::desktop::set_follow_mode_for_test(0);
    let (mut ctx, mut app) = setup(&mut target);
    let bottom = node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0;
    assert!(bottom < 0.0, "智能档首次打开应贴底：{bottom}");
    assert!(text_bounds_containing(&ctx, "标记 4 的正文收回").is_some_and(|r| r.y0 >= 0. && r.y1 <= 400.));
    wheel_up(&mut ctx, &mut target, &mut app);
    frames(&mut ctx, &mut target, &mut app, 2);
    let scrolled = node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0;
    assert!(scrolled > bottom + 100., "上翻应移动视口：{bottom} -> {scrolled}");
    assert!(node_bounds(&ctx, "回到底部").is_some(), "上翻偏离末尾应显示回到底部");
    app.turns.push(sample_turn("第五问", "智能档新增回答"));
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!((node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0 - scrolled).abs() < 1., "智能档上翻后新内容不抢滚动");
    let added = text_bounds_containing(&ctx, "智能档新增回答").expect("新增回答应存在");
    assert!(added.y0 >= 400., "上翻时新增回答留在视口外：{added:?}");
    click_label(&mut ctx, &mut target, &mut app, "回到底部");
    frames(&mut ctx, &mut target, &mut app, 2);
    assert!(node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0 < 0.0, "点击回到底部后应贴底");
    assert!(text_bounds_containing(&ctx, "智能档新增回答").is_some_and(|r| r.y0 >= 0. && r.y1 <= 400.), "回到底部后新增回答可见");
    assert!(node_bounds(&ctx, "回到底部").is_none(), "回到底部后按钮收起");
    app.turns.push(sample_turn("第六问", "智能档继续跟随"));
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!(node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0 < 0.0, "智能档回到底部后恢复跟随");
    assert!(text_bounds_containing(&ctx, "智能档继续跟随").is_some_and(|r| r.y0 >= 0. && r.y1 <= 400.), "恢复跟随后新回答可见");

    // 始终：上翻后没有新内容仍停在原位置；新内容一到（含流式追加与运行事件）立即回到底部。
    crate::desktop::set_follow_mode_for_test(1);
    let first_y = |ctx: &cpui::Context| node_bounds(ctx, "收起第 1 轮消息").unwrap().y0;
    let (mut ctx, mut app) = setup(&mut target);
    let bottom = first_y(&ctx);
    wheel_up(&mut ctx, &mut target, &mut app);
    frames(&mut ctx, &mut target, &mut app, 2);
    let scrolled = first_y(&ctx);
    assert!(scrolled > bottom + 100., "始终档上翻应移动视口：{bottom} -> {scrolled}");
    assert!(node_bounds(&ctx, "回到底部").is_some(), "始终档上翻也应看到回到底部入口");
    app.turns.push(sample_turn("第五问", "始终档新增回答"));
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!(first_y(&ctx) < 0.0, "始终档新内容到达应贴底");
    assert!(text_bounds_containing(&ctx, "始终档新增回答").is_some_and(|r| r.y0 >= 0. && r.y1 <= 400.), "始终档新增回答可见");
    let stream_bottom = first_y(&ctx);
    wheel_up(&mut ctx, &mut target, &mut app);
    frames(&mut ctx, &mut target, &mut app, 2);
    let before_short = first_y(&ctx);
    assert!(before_short > stream_bottom + 100., "始终档上翻应离开末尾：{stream_bottom} -> {before_short}");
    app.turns.last_mut().unwrap().answer.push('x');
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!((first_y(&ctx) - stream_bottom).abs() < 1., "始终档一字符流式增量也应贴底：上翻 {before_short}，增量后 {}", first_y(&ctx));
    assert!(node_bounds(&ctx, "回到底部").is_none(), "始终档一字符增量后按钮应收起");
    wheel_up(&mut ctx, &mut target, &mut app);
    frames(&mut ctx, &mut target, &mut app, 2);
    app.turns.last_mut().unwrap().answer.push_str(&format!("\n\n{long}始终档流式增量。"));
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!(first_y(&ctx) < 0.0, "始终档流式增长也应贴底");
    assert!(text_bounds_containing(&ctx, "始终档流式增量").is_some_and(|r| r.y0 >= 0. && r.y1 <= 400.), "流式增量后仍看到末尾");

    // 运行事件与文件差异属于新内容；pending 占位错误在 live 结束失败时才计入。
    for (kind, text) in [
        ("tool", "Read · 已完成"),
        ("step", "开始生成"),
        ("summary", "状态摘要"),
        ("thinking", "开始思考"),
        ("error", "合成错误"),
        ("diff", r#"{"path":"src/lib.rs","start":1,"before":"a","after":"b","truncated":false}"#),
    ] {
        let (mut ctx, mut app) = setup(&mut target);
        let bottom = first_y(&ctx);
        wheel_up(&mut ctx, &mut target, &mut app);
        frames(&mut ctx, &mut target, &mut app, 2);
        let up = first_y(&ctx);
        assert!(up > bottom + 100., "{kind} 上翻应离开末尾：{bottom} -> {up}");
        let _ = app.turns.last_mut().unwrap().consume(Ok(super::runtime::Event { kind: kind.into(), text: text.into() }));
        frames(&mut ctx, &mut target, &mut app, 4);
        assert!(node_bounds(&ctx, "回到底部").is_none(), "{kind} 事件应贴底");
        assert!(first_y(&ctx) < up - 100., "{kind} 事件应移动视口：上翻 {up}，事件后 {}", first_y(&ctx));
    }
    let (mut ctx, mut app) = setup(&mut target);
    app.turns.last_mut().unwrap().error = "生成中断，未收到完成信号".into();
    app.activity = Some("正在生成".into());
    frames(&mut ctx, &mut target, &mut app, 2);
    wheel_up(&mut ctx, &mut target, &mut app);
    frames(&mut ctx, &mut target, &mut app, 2);
    let up = first_y(&ctx);
    app.activity = None;
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!(node_bounds(&ctx, "回到底部").is_none(), "live 结束出现错误应贴底");
    assert!(first_y(&ctx) < up - 100., "live 结束错误应移动视口：上翻 {up}，结束后 {}", first_y(&ctx));

    // 始终：上翻时展开折叠代码块只改布局高度，不算新内容，不应把视口拉到底部。
    let (mut ctx, mut app) = setup(&mut target);
    let code = (1..=80).map(|i| format!("line{i:04}\n")).collect::<String>();
    app.turns[2].answer = format!("```rust\n{code}```\n");
    frames(&mut ctx, &mut target, &mut app, 4);
    let label = "再显示 73 行";
    let button = node_bounds(&ctx, label).expect("超长代码块应折叠并显示展开按钮");
    ctx.input.pointer = Some((300., 250.));
    ctx.input.scroll = button.y0 as f32 - 180.;
    ctx.frame(&mut target, &mut app);
    ctx.input.scroll = 0.;
    ctx.input.pointer = None;
    frames(&mut ctx, &mut target, &mut app, 3);
    let button = node_bounds(&ctx, label).expect("滚动后展开按钮仍应可见");
    assert!(button.y0 > 0. && button.y1 < 400., "展开按钮应滚入视口：{button:?}");
    let before = first_y(&ctx);
    click_label(&mut ctx, &mut target, &mut app, label);
    frames(&mut ctx, &mut target, &mut app, 4);
    assert!(accessibility_text(&ctx).contains("line0080"), "展开后应显示末行");
    assert!((first_y(&ctx) - before).abs() < 1., "始终档展开代码不应把视口拉到底部：{before} -> {}", first_y(&ctx));
    assert!(node_bounds(&ctx, "回到底部").is_some(), "展开后仍偏离末尾，应显示回到底部");

    // 手动：首次仍落在最新一条；新内容不滚；点「回到底部」只滚一次，之后又停在不跟随。
    crate::desktop::set_follow_mode_for_test(2);
    let (mut ctx, mut app) = setup(&mut target);
    assert!(node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0 < 0.0, "手动档首次打开仍落在最新一条");
    app.turns.push(sample_turn("第五问", "手动档新增回答"));
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!(text_bounds_containing(&ctx, "手动档新增回答").is_some_and(|r| r.y0 >= 400.), "手动档新内容不主动滚动");
    assert!(node_bounds(&ctx, "回到底部").is_some(), "手动档偏离末尾应显示回到底部");
    click_label(&mut ctx, &mut target, &mut app, "回到底部");
    frames(&mut ctx, &mut target, &mut app, 2);
    assert!(text_bounds_containing(&ctx, "手动档新增回答").is_some_and(|r| r.y0 >= 0. && r.y1 <= 400.), "手动档点击后回到底部");
    app.turns.push(sample_turn("第六问", "手动档再次新增"));
    frames(&mut ctx, &mut target, &mut app, 3);
    assert!(text_bounds_containing(&ctx, "手动档再次新增").is_some_and(|r| r.y0 >= 400.), "手动档点击后不再自动跟随");
    assert!(node_bounds(&ctx, "回到底部").is_some(), "手动档再次偏离应重新显示按钮");
    crate::desktop::set_follow_mode_for_test(crate::desktop::FOLLOW_MODE_DEFAULT);
}

#[test]
fn rail_jump_and_find_step_scroll_the_message_view_to_the_turn() {
    struct ScrollApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
        find: Option<Find<'static>>,
    }
    impl cpui::App for ScrollApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (view, turns, draft, pictures, thumbs, db, find) = (
                &mut self.view,
                &self.turns,
                &mut self.draft,
                &mut self.pictures,
                &mut self.thumbs,
                &self.db,
                self.find.as_ref(),
            );
            ui.column().w(600.).h(400.).p(8).children(|ui| {
                view.show(ui, turns, draft, pictures, thumbs, db, super::Expand::default(), None, "/tmp", find);
            });
        }
    }
    let long = "逐行正文。\n\n".repeat(12);
    let turns = (1..=4)
        .map(|n| sample_turn(&format!("第 {n} 轮的问题"), &format!("{long}标记 {n} 的正文收回。")))
        .collect::<Vec<_>>();
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(600.0, 400.0, 1.0).unwrap();
    let mut app = ScrollApp {
        view: View::default(),
        turns,
        draft: String::new(),
        pictures: pictures::Pictures::default(),
        thumbs: pictures::Thumbs::default(),
        db: rusqlite::Connection::open_in_memory().unwrap(),
        find: None,
    };
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    // 默认贴底：第一轮在视口之外。
    let top = node_bounds(&ctx, "收起第 1 轮消息").expect("第一轮标题应存在");
    assert!(top.y0 < 0.0, "初始应贴在底部，第一轮在视口外：{top:?}");

    // 点大纲轨道的第一道刻度：View 自己滚过去并把 run_jump 清空。
    let first = node_bounds(&ctx, "跳到第 1 轮：第 1 轮的问题").expect("三轮以上应显示轨道");
    pointer_click(&mut ctx, &mut target, &mut app, first);
    ctx.frame(&mut target, &mut app);
    assert!(app.view.run_jump.is_none(), "点完即清空，不再交给父模块");
    let jumped = node_bounds(&ctx, "收起第 1 轮消息").expect("第一轮标题应存在");
    assert!(jumped.y0 >= 0.0, "跳转后第一轮应进入视口：{jumped:?}");

    // 查找序号变化时滚到命中所在的轮次：每轮各一处命中，序号 0 到 3 依次对应第 1 到第 4 轮。
    app.find = Some(Find { query: "标记", active: 0, hits: Some(&[0, 1, 2, 3]) });
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(app.view.scrolled_hit, Some(0));
    app.find = Some(Find { query: "标记", active: 3, hits: Some(&[0, 1, 2, 3]) });
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(app.view.scrolled_hit, Some(3));
    let hit = text_bounds_containing(&ctx, "标记 4 的正文收回").expect("第四条命中的正文段落应存在");
    assert!(
        hit.y0 >= 0.0 && hit.y1 <= 400.0,
        "第四条命中应把命中的正文段落滚进视口，而不只是轮次标题：{hit:?}"
    );
}

#[test]
fn find_scrolls_the_hit_body_into_view_once_without_fighting_the_user() {
    struct ScrollApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
        find: Option<Find<'static>>,
    }
    impl cpui::App for ScrollApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (view, turns, draft, pictures, thumbs, db, find) = (
                &mut self.view,
                &self.turns,
                &mut self.draft,
                &mut self.pictures,
                &mut self.thumbs,
                &self.db,
                self.find.as_ref(),
            );
            ui.column().w(600.).h(400.).p(8).children(|ui| {
                view.show(ui, turns, draft, pictures, thumbs, db, super::Expand::default(), None, "/tmp", find);
            });
        }
    }
    let filler = "逐行正文。\n\n".repeat(12);
    let turns = vec![
        sample_turn(
            "第 1 轮的问题",
            &format!("{filler}命中甲在首轮的回答段落。\n\n{filler}首轮尾段。"),
        ),
        sample_turn(
            "第 2 轮的问题",
            &format!("{filler}命中乙在第二轮的回答段落。\n\n{filler}第二轮尾段。"),
        ),
        sample_turn("第 3 轮的问题", &format!("{filler}第三轮尾段。")),
        sample_turn(
            "第 4 轮的问题",
            &format!("{filler}命中甲在末轮的回答段落。\n\n{filler}末轮尾段。"),
        ),
    ];
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(600.0, 400.0, 1.0).unwrap();
    let mut app = ScrollApp {
        view: View::default(),
        turns,
        draft: String::new(),
        pictures: pictures::Pictures::default(),
        thumbs: pictures::Thumbs::default(),
        db: rusqlite::Connection::open_in_memory().unwrap(),
        find: None,
    };
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    let visible = |ctx: &cpui::Context, needle: &str| {
        text_bounds_containing(ctx, needle).is_some_and(|r| r.y0 >= 0.0 && r.y1 <= 400.0)
    };

    // 首次命中在第 1 轮正文里：滚进的是命中正文，不是轮次标题，且之后几帧不漂移、不振荡。
    app.find = Some(Find { query: "命中甲", active: 0, hits: Some(&[0, 3]) });
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(app.view.scrolled_hit, Some(0));
    let first = text_bounds_containing(&ctx, "命中甲在首轮的回答段落。").expect("首轮命中正文应存在");
    assert!(first.y0 >= 0.0 && first.y1 <= 400.0, "首轮命中的正文段落应进入视口：{first:?}");
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(text_bounds_containing(&ctx, "命中甲在首轮的回答段落。"), Some(first), "第 6 帧不应漂移");
    for _ in 0..4 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(text_bounds_containing(&ctx, "命中甲在首轮的回答段落。"), Some(first), "第 10 帧不应漂移");

    // 切到末轮命中：滚到的是末轮正文里的命中段落（前面 12 段、后面 12 段），不是末轮标题或底部。
    app.find = Some(Find { query: "命中甲", active: 1, hits: Some(&[0, 3]) });
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(app.view.scrolled_hit, Some(1));
    let last = text_bounds_containing(&ctx, "命中甲在末轮的回答段落。").expect("末轮命中正文应存在");
    assert!(last.y0 >= 0.0 && last.y1 <= 400.0, "末轮命中的正文段落应进入视口：{last:?}");
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(text_bounds_containing(&ctx, "命中甲在末轮的回答段落。"), Some(last), "末轮第 6 帧不应漂移");
    for _ in 0..4 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(text_bounds_containing(&ctx, "命中甲在末轮的回答段落。"), Some(last), "末轮第 10 帧不应漂移");

    // 保持查找词与序号不变时，用户点第一轮大纲或被滚轮滚动，都不应被强制拉回末轮命中。
    let first_rail = node_bounds(&ctx, "跳到第 1 轮：第 1 轮的问题").expect("三轮以上应显示轨道");
    pointer_click(&mut ctx, &mut target, &mut app, first_rail);
    for _ in 0..4 {
        ctx.frame(&mut target, &mut app);
    }
    assert!(
        !visible(&ctx, "命中甲在末轮的回答段落。"),
        "点第一轮大纲后不应被拉回末轮命中"
    );
    let first_title = node_bounds(&ctx, "收起第 1 轮消息").expect("第一轮标题应存在");
    assert!(first_title.y0 >= 0.0 && first_title.y1 <= 400.0, "点第一轮大纲后应停在第 1 轮：{first_title:?}");
    ctx.input.pointer = Some((300., 250.));
    ctx.input.scroll = 240.;
    ctx.frame(&mut target, &mut app);
    ctx.input.scroll = 0.;
    ctx.input.pointer = None;
    for _ in 0..4 {
        ctx.frame(&mut target, &mut app);
    }
    assert!(
        node_bounds(&ctx, "收起第 1 轮消息").unwrap().y0 < 0.0,
        "滚轮应把视口从顶部移开"
    );
    assert!(
        !visible(&ctx, "命中甲在末轮的回答段落。"),
        "保持查找词时滚轮滚动不应被拉回末轮命中"
    );

    // 同一查询词与序号重复设置也不抢滚动；换词后 active=0 应跳到新命中。
    app.find = Some(Find { query: "命中甲", active: 1, hits: None });
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert!(
        !visible(&ctx, "命中甲在末轮的回答段落。"),
        "查找词与序号都没变时不应重新滚回末轮命中"
    );
    app.find = Some(Find { query: "命中乙", active: 0, hits: Some(&[1]) });
    for _ in 0..3 {
        ctx.frame(&mut target, &mut app);
    }
    assert_eq!(app.view.scrolled_hit, Some(0));
    let second = text_bounds_containing(&ctx, "命中乙在第二轮的回答段落。").expect("第二轮命中正文应存在");
    assert!(second.y0 >= 0.0 && second.y1 <= 400.0, "换词后 active=0 的命中正文应进入视口：{second:?}");
}

#[cfg(test)]
mod stream_fade_tests {
    use super::*;
    use std::time::{Duration, Instant};

    struct FadeApp {
        view: View,
        text: String,
        live: bool,
    }

    impl cpui::App for FadeApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(400.).p(12.).children(|ui| {
                self.view.body(ui, 0, true, &self.text, &[], self.live, false);
            });
        }
    }

    fn frame_at(
        ctx: &mut cpui::Context,
        target: &mut cpui::Offscreen,
        app: &mut FadeApp,
        start: Instant,
        ms: u64,
    ) {
        ctx.input.time = Some(start + Duration::from_millis(ms));
        ctx.frame(target, app);
    }

    fn region_rect(rect: cpui::accesskit::Rect) -> (usize, usize, usize, usize) {
        (
            rect.x0.floor().max(0.) as usize,
            rect.y0.floor().max(0.) as usize,
            rect.x1.ceil().max(0.) as usize,
            rect.y1.ceil().max(0.) as usize,
        )
    }

    fn region_pixels(snap: &cpui_render::Snapshot, rect: (usize, usize, usize, usize)) -> Vec<u32> {
        let (x0, y0, x1, y1) = rect;
        let mut out = Vec::new();
        for y in y0..y1.min(snap.height as usize) {
            for x in x0..x1.min(snap.width as usize) {
                out.push(snap.pixels[y * snap.width as usize + x]);
            }
        }
        out
    }

    fn ink(snap: &cpui_render::Snapshot, rect: (usize, usize, usize, usize)) -> u64 {
        region_pixels(snap, rect)
            .into_iter()
            .map(|pixel| {
                let r = (pixel >> 16) & 0xff;
                let g = (pixel >> 8) & 0xff;
                let b = pixel & 0xff;
                (255 - r + 255 - g + 255 - b) as u64
            })
            .sum()
    }

    /// 旧正文仍在原位且亮度基本不变：留 2% 给离屏局部重绘的抗锯齿差异；
    /// 若误重播淡入，首帧会掉到约 18%，远低于这个阈值。
    fn assert_old_stable(
        ctx: &cpui::Context,
        snap: &cpui_render::Snapshot,
        needle: &str,
        baseline_bounds: cpui::accesskit::Rect,
        baseline_ink: u64,
        message: &str,
    ) {
        let now = text_bounds_containing(ctx, needle).expect("旧正文节点");
        assert_eq!(
            (
                now.x0.to_bits(),
                now.y0.to_bits(),
                now.x1.to_bits(),
                now.y1.to_bits()
            ),
            (
                baseline_bounds.x0.to_bits(),
                baseline_bounds.y0.to_bits(),
                baseline_bounds.x1.to_bits(),
                baseline_bounds.y1.to_bits()
            ),
            "{message}：旧正文位置变化"
        );
        let current = ink(snap, region_rect(now));
        assert!(
            current * 100 >= baseline_ink * 98 && current * 100 <= baseline_ink * 102,
            "{message}：旧正文亮度变化过大：baseline {baseline_ink} current {current}"
        );
    }

    #[test]
    fn prose_chunks_split_headings_lists_and_quotes_at_top_level_blocks() {
        let text = "# 标题\n\n- 一\n- 二\n\n> 引用\n\n尾部";
        let chunks = prose_chunks(text, 14.0);
        let bodies: Vec<&str> = chunks
            .iter()
            .map(|chunk| &text[chunk.start..chunk.end])
            .collect();
        assert_eq!(bodies, vec!["# 标题", "- 一", "- 二", "> 引用", "尾部"]);
        assert!(
            chunks.windows(2).all(|pair| pair[0].end < pair[1].start),
            "块之间应跳过空行且互不重叠"
        );
        let gaps: Vec<f32> = chunks.iter().map(|chunk| chunk.gap).collect();
        assert_eq!(gaps, vec![0.0, 14.0, 3.5, 14.0, 14.0]);
    }

    #[test]
    fn streaming_answer_fades_only_new_blocks_and_old_text_stays_put() {
        let mut theme = cpui::Theme::light();
        theme.motion = 0.15;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(400., 360., 1.).unwrap();
        let start = Instant::now();
        let mut app = FadeApp {
            view: View::default(),
            text: "旧正文保持不变。".into(),
            live: true,
        };
        for at in [0, 100, 200, 300] {
            frame_at(&mut ctx, &mut target, &mut app, start, at);
        }
        let old_bounds = text_bounds_containing(&ctx, "旧正文保持不变").expect("旧正文节点");
        let old_ink = ink(target.snapshot(), region_rect(old_bounds));
        assert!(old_ink > 0, "旧正文应已显示");

        app.text.push_str("\n\n新段落淡入内容。");
        // 新块刚出现：旧正文不重播淡入，新块尚未完全不透明。
        frame_at(&mut ctx, &mut target, &mut app, start, 310);
        let early_rect =
            region_rect(text_bounds_containing(&ctx, "新段落淡入内容").expect("新块节点"));
        let early_ink = ink(target.snapshot(), early_rect);
        assert_old_stable(
            &ctx,
            target.snapshot(),
            "旧正文保持不变",
            old_bounds,
            old_ink,
            "新块到达不应重播旧正文淡入",
        );

        frame_at(&mut ctx, &mut target, &mut app, start, 380);
        let mid_rect =
            region_rect(text_bounds_containing(&ctx, "新段落淡入内容").expect("新块节点"));
        let mid_ink = ink(target.snapshot(), mid_rect);
        assert_old_stable(
            &ctx,
            target.snapshot(),
            "旧正文保持不变",
            old_bounds,
            old_ink,
            "淡入中旧正文不变",
        );

        for at in [450, 550, 700] {
            frame_at(&mut ctx, &mut target, &mut app, start, at);
        }
        let final_access = text_bounds_containing(&ctx, "新段落淡入内容").expect("新块节点");
        let final_rect = region_rect(final_access);
        let final_ink = ink(target.snapshot(), final_rect);
        assert_old_stable(
            &ctx,
            target.snapshot(),
            "旧正文保持不变",
            old_bounds,
            old_ink,
            "淡入中旧正文不变",
        );
        assert!(
            mid_ink > early_ink,
            "新块透明度应随帧上升：early {early_ink} mid {mid_ink}"
        );
        assert!(
            final_ink >= mid_ink,
            "新块应继续收敛到完全不透明：mid {mid_ink} final {final_ink}"
        );
        assert!(
            early_ink * 2 < final_ink,
            "首帧新块应可见地淡入而非直接全亮：early {early_ink} final {final_ink}"
        );

        // 流式结束后切回整体渲染，块间距与位置不变。
        app.live = false;
        frame_at(&mut ctx, &mut target, &mut app, start, 800);
        let settled = text_bounds_containing(&ctx, "新段落淡入内容").expect("结束后新块节点");
        assert!(
            (settled.y0 - final_access.y0).abs() < 0.01,
            "结束后位置应保持一致：live {final_access:?} settled {settled:?}"
        );
        assert_old_stable(
            &ctx,
            target.snapshot(),
            "旧正文保持不变",
            old_bounds,
            old_ink,
            "结束后旧正文不变",
        );
    }

    #[test]
    fn streaming_answer_fade_skips_when_motion_reduced() {
        let mut theme = cpui::Theme::light();
        theme.motion = 0.0;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(400., 300., 1.).unwrap();
        let start = Instant::now();
        let mut app = FadeApp {
            view: View::default(),
            text: "第一段不动。".into(),
            live: true,
        };
        frame_at(&mut ctx, &mut target, &mut app, start, 0);
        frame_at(&mut ctx, &mut target, &mut app, start, 100);
        let old_rect = region_rect(text_bounds_containing(&ctx, "第一段不动").expect("旧正文节点"));
        let old_region = region_pixels(target.snapshot(), old_rect);

        app.text.push_str("\n\n第二段直接显示。");
        frame_at(&mut ctx, &mut target, &mut app, start, 110);
        let new_rect =
            region_rect(text_bounds_containing(&ctx, "第二段直接显示").expect("新正文节点"));
        let immediate = region_pixels(target.snapshot(), new_rect);
        let immediate_ink = ink(target.snapshot(), new_rect);
        assert!(immediate_ink > 0, "减少动效时新内容应直接可见");
        assert_eq!(region_pixels(target.snapshot(), old_rect), old_region);

        frame_at(&mut ctx, &mut target, &mut app, start, 400);
        frame_at(&mut ctx, &mut target, &mut app, start, 600);
        let later_rect =
            region_rect(text_bounds_containing(&ctx, "第二段直接显示").expect("新正文节点"));
        assert_eq!(later_rect, new_rect, "减少动效时新内容不应发生位移");
        assert_eq!(
            region_pixels(target.snapshot(), later_rect),
            immediate,
            "减少动效时不播放淡入"
        );
        assert_eq!(region_pixels(target.snapshot(), old_rect), old_region);
    }

    #[test]
    fn streaming_code_block_fades_new_block_without_replaying_settled_prose() {
        let mut theme = cpui::Theme::light();
        theme.motion = 0.15;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(400., 360., 1.).unwrap();
        let start = Instant::now();
        let mut app = FadeApp {
            view: View::default(),
            text: "前置正文。".into(),
            live: true,
        };
        for at in [0, 100, 200, 300, 400] {
            frame_at(&mut ctx, &mut target, &mut app, start, at);
        }
        let old_bounds = text_bounds_containing(&ctx, "前置正文").expect("前置正文节点");
        let old_ink = ink(target.snapshot(), region_rect(old_bounds));
        app.text.push_str("\n\n```rust\nlet x = 1;\n```\n");
        frame_at(&mut ctx, &mut target, &mut app, start, 405);
        let early_rect =
            region_rect(text_bounds_containing(&ctx, "let x = 1;").expect("代码块节点"));
        let early_ink = ink(target.snapshot(), early_rect);
        assert_old_stable(
            &ctx,
            target.snapshot(),
            "前置正文",
            old_bounds,
            old_ink,
            "新代码块不应让旧正文重播淡入",
        );

        for at in [480, 600, 800] {
            frame_at(&mut ctx, &mut target, &mut app, start, at);
        }
        let final_rect =
            region_rect(text_bounds_containing(&ctx, "let x = 1;").expect("代码块节点"));
        let final_ink = ink(target.snapshot(), final_rect);
        assert_old_stable(
            &ctx,
            target.snapshot(),
            "前置正文",
            old_bounds,
            old_ink,
            "代码块淡入时旧正文不变",
        );
        assert!(
            final_ink > early_ink,
            "代码块卡片应从透明淡入：early {early_ink} final {final_ink}"
        );
        assert!(
            early_ink * 2 < final_ink,
            "代码块首帧应明显未全亮：early {early_ink} final {final_ink}"
        );
    }

    #[test]
    fn streaming_answer_fade_converges_when_generation_stops() {
        let mut theme = cpui::Theme::light();
        theme.motion = 0.15;
        let mut ctx = cpui::Context::new(theme);
        let mut target = cpui::Offscreen::new(400., 300., 1.).unwrap();
        let start = Instant::now();
        let mut app = FadeApp {
            view: View::default(),
            text: "旧正文。".into(),
            live: true,
        };
        for at in [0, 100, 200, 300] {
            frame_at(&mut ctx, &mut target, &mut app, start, at);
        }
        app.text.push_str("\n\n流式中断的新段落。");
        frame_at(&mut ctx, &mut target, &mut app, start, 310);
        let early_rect =
            region_rect(text_bounds_containing(&ctx, "流式中断的新段落").expect("新段落节点"));
        let early_ink = ink(target.snapshot(), early_rect);
        assert!(early_ink > 0);

        app.live = false;
        frame_at(&mut ctx, &mut target, &mut app, start, 320);
        let stopped_rect =
            region_rect(text_bounds_containing(&ctx, "流式中断的新段落").expect("新段落节点"));
        let stopped_pixels = region_pixels(target.snapshot(), stopped_rect);
        let stopped_ink = ink(target.snapshot(), stopped_rect);
        assert!(
            stopped_ink > early_ink,
            "停止后应立刻收敛到全亮：early {early_ink} stopped {stopped_ink}"
        );
        frame_at(&mut ctx, &mut target, &mut app, start, 700);
        let later_rect =
            region_rect(text_bounds_containing(&ctx, "流式中断的新段落").expect("新段落节点"));
        assert_eq!(later_rect, stopped_rect);
        assert_eq!(
            region_pixels(target.snapshot(), later_rect),
            stopped_pixels,
            "停止后不再有动画变化"
        );
    }
}

#[test]
fn viewer_zoom_clamps_and_disables_step_at_bounds() {
    assert_eq!(viewer_clamp_zoom(f32::NAN), 1.0);
    assert_eq!(viewer_clamp_zoom(0.01), VIEWER_MIN_ZOOM);
    assert_eq!(viewer_clamp_zoom(100.0), VIEWER_MAX_ZOOM);
    assert_eq!(viewer_step_zoom(VIEWER_MAX_ZOOM, true), VIEWER_MAX_ZOOM);
    assert_eq!(viewer_step_zoom(VIEWER_MIN_ZOOM, false), VIEWER_MIN_ZOOM);
    assert!(!viewer_can_zoom(VIEWER_MAX_ZOOM, true));
    assert!(viewer_can_zoom(VIEWER_MAX_ZOOM, false));
    assert!(!viewer_can_zoom(VIEWER_MIN_ZOOM, false));
    assert!(viewer_can_zoom(VIEWER_MIN_ZOOM, true));
    assert_eq!(viewer_fit_zoom((1000, 500), (300., 400.)), 0.3);
    assert_eq!(viewer_fit_zoom((10, 10), (100., 100.)), VIEWER_MAX_ZOOM);
    assert_eq!(
        viewer_fit_zoom((10000, 10000), (100., 100.)),
        VIEWER_MIN_ZOOM
    );
}

#[test]
fn viewer_opens_turn_gallery_and_closes_on_escape_close_and_cwd_change() {
    struct ViewerApp {
        view: View,
        turns: Vec<Turn>,
        draft: String,
        pictures: pictures::Pictures,
        thumbs: pictures::Thumbs,
        db: rusqlite::Connection,
        cwd: String,
    }
    impl cpui::App for ViewerApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(700.).h(520.).p(8).children(|ui| {
                self.view.show(
                    ui,
                    &self.turns,
                    &mut self.draft,
                    &mut self.pictures,
                    &mut self.thumbs,
                    &self.db,
                    super::Expand::default(),
                    None,
                    &self.cwd,
                    None,
                );
            });
        }
    }
    let dir = std::env::temp_dir().join(format!(
        "doggy-toolbox-viewer-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let first = dir.join("first.png");
    let second = dir.join("second.png");
    let png = cpui_render::png::encode(640, 320, &[70, 130, 180, 255].repeat(640 * 320));
    std::fs::write(&first, &png).unwrap();
    std::fs::write(&second, &png).unwrap();
    let turns = vec![sample_turn(
        "看图",
        &format!(
            "![甲]({})\n\n![乙]({})\n",
            first.display(),
            second.display()
        ),
    )];
    let mut theme = cpui::Theme::light();
    theme.motion = 0.0;
    let mut ctx = cpui::Context::new(theme);
    let mut target = cpui::Offscreen::new(700.0, 520.0, 1.0).unwrap();
    let mut app = ViewerApp {
        view: View::default(),
        turns,
        draft: String::new(),
        pictures: pictures::Pictures::default(),
        thumbs: pictures::Thumbs::default(),
        db: rusqlite::Connection::open_in_memory().unwrap(),
        cwd: dir.to_string_lossy().into_owned(),
    };
    let first_image = |ctx: &cpui::Context| {
        ctx.accessibility()
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Image && node.label() == Some("甲"))
            .and_then(|(_, node)| node.bounds())
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let image = loop {
        ctx.frame(&mut target, &mut app);
        if let Some(rect) = first_image(&ctx) {
            break rect;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "图片未在 3 秒内解码完成"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    pointer_click(&mut ctx, &mut target, &mut app, image);
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    let text = accessibility_text(&ctx);
    assert!(
        text.contains("图片查看器"),
        "点击正文图片应打开查看器：{text}"
    );
    assert!(text.contains("1/2"), "应显示当前序号：{text}");
    let prev_disabled = ctx.accessibility().nodes.iter().any(|(_, node)| {
        node.role() == Role::Button && node.label() == Some("上一张") && node.is_disabled()
    });
    assert!(prev_disabled, "第一张时上一张按钮应禁用：{text}");
    click_label(&mut ctx, &mut target, &mut app, "下一张");
    let text = accessibility_text(&ctx);
    assert!(text.contains("2/2"), "切换到第二张：{text}");
    let next_disabled = ctx.accessibility().nodes.iter().any(|(_, node)| {
        node.role() == Role::Button && node.label() == Some("下一张") && node.is_disabled()
    });
    assert!(next_disabled, "最后一张时下一张按钮应禁用：{text}");
    click_label(&mut ctx, &mut target, &mut app, "上一张");
    assert!(accessibility_text(&ctx).contains("1/2"), "应能回到第一张");

    ctx.input.keys = vec![cpui::Key::Escape];
    ctx.frame(&mut target, &mut app);
    ctx.input.keys.clear();
    ctx.frame(&mut target, &mut app);
    assert!(
        !accessibility_text(&ctx).contains("图片查看器"),
        "Esc 应关闭查看器"
    );

    let image = first_image(&ctx).expect("关闭后正文图片仍在");
    pointer_click(&mut ctx, &mut target, &mut app, image);
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(
        accessibility_text(&ctx).contains("图片查看器"),
        "再次点击应重新打开"
    );
    click_label(&mut ctx, &mut target, &mut app, "关闭");
    assert!(
        !accessibility_text(&ctx).contains("图片查看器"),
        "关闭按钮应关闭查看器"
    );

    let image = first_image(&ctx).expect("关闭后正文图片仍在");
    pointer_click(&mut ctx, &mut target, &mut app, image);
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(
        accessibility_text(&ctx).contains("图片查看器"),
        "第三次点击应重新打开"
    );
    app.cwd = other.to_string_lossy().into_owned();
    ctx.frame(&mut target, &mut app);
    ctx.frame(&mut target, &mut app);
    assert!(
        !accessibility_text(&ctx).contains("图片查看器"),
        "换 cwd 后不应残留旧查看器"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
