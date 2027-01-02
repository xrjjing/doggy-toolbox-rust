//! 侧栏和消息区分别滚动；标题和输入面板不进入滚动容器。
use super::files::{self, DirState, Entry};
use super::git::{self, DiffState, Group, StatusState};
use super::import::DIALOG;
use super::{Assistant, Chat, agent_icon, messages};
use cpui::{Align, Color, IconName as Icon, Key, Shortcut, Theme, Ui, Waker};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// 会话阅读区宽度拖拽状态：拖左把手向左、右把手向右都会把内容带加宽（1px = 2px）。
#[derive(Clone, Copy)]
struct WidthDrag {
    start_x: f32,
    start_width: f32,
    side: f32,
    max: f32,
}

pub(super) struct Workspace {
    collapsed: bool,
    history_open: bool,
    folded: HashSet<String>,
    more: bool,
    title_editing: bool,
    title_draft: String,
    pub(super) options: bool,
    // 删除会使 Vec 的索引复用，不能让旧编辑器的撤销历史跟到下一个会话。
    pub(super) generation: usize,
    // 同一实际目录的 Git 根只查一次，避免界面每帧访问文件系统；改动 cwd 会产生新键。
    roots: HashMap<String, String>,
    // 会话内查找；None 表示查找条关闭。
    find: Option<FindState>,
    // 阅读宽度（默认 760、最小 560）：桌面偏好下发，拖拽松手后交回桌面保存。
    reading_width: f32,
    width_drag: Option<WidthDrag>,
    width_change: Option<f32>,
}

impl Default for Workspace {
    fn default() -> Self {
        Self {
            collapsed: false,
            history_open: false,
            folded: HashSet::new(),
            more: false,
            title_editing: false,
            title_draft: String::new(),
            options: false,
            generation: 0,
            roots: HashMap::new(),
            find: None,
            reading_width: crate::desktop::CHAT_WIDTH_DEFAULT,
            width_drag: None,
            width_change: None,
        }
    }
}

/// 会话内查找条状态：命中只存轮次下标；查询词、轮数或末轮回答内容变了才重扫。
#[derive(Default)]
struct FindState {
    query: String,
    active: usize,
    hits: Vec<usize>,
    scanned: (String, usize),
    last_answer: u64,
    focus: bool,
}

/// 命中序号在 `0..count` 之间循环：到尾回到首条，到头回到末条。
pub(super) fn cycle_hit(active: usize, count: usize, forward: bool) -> usize {
    if count == 0 {
        return 0;
    }
    if forward {
        (active + 1) % count
    } else {
        (active + count - 1) % count
    }
}

impl Workspace {
    pub(super) fn switch(&mut self) {
        self.history_open = false;
        self.more = false;
        self.title_editing = false;
        self.options = false;
        self.find = None;
        self.width_drag = None;
        self.width_change = None;
    }

    pub(super) fn find_open(&self) -> bool {
        self.find.is_some()
    }

    /// 打开查找条并把光标交给它的输入框；已经在找时只重新聚焦，不清查询词。
    pub(super) fn open_find(&mut self) {
        self.find.get_or_insert_with(FindState::default).focus = true;
    }

    pub(super) fn close_find(&mut self) {
        self.find = None;
    }

    /// 从全局搜索打开会话时展开所属项目，保证侧栏能找到当前会话。
    pub(super) fn reveal_chat(&mut self, cwd: &str) {
        let root = project_root(cwd);
        self.folded.remove(&root);
    }
}

// 会话侧栏与主导航同源：浅色柔白微透、深色石墨黑，叠在整窗壁纸之上并保持正文对比。
fn sidebar_surface(t: Theme) -> Color {
    if t.is_dark() {
        Color::hex(0x0c0d0f).alpha(0.48)
    } else {
        t.surface.mix(t.background, 0.34).alpha(0.58)
    }
}

// 侧栏与对话区之间沿用主导航的 1px 细线，不额外给卡片加粗描边。
fn sidebar_edge(t: Theme) -> Color {
    t.border.alpha(if t.is_dark() { 0.68 } else { 0.85 })
}

/// 项目树节点显示名：完整路径保留在提示中，列表行优先展示末级目录名。
pub(super) fn project_display_name(path: &str) -> &str {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return "启动目录";
    }
    Path::new(trimmed)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

/// 会话归属项目：最近一层包含 `.git` 文件或目录的祖先，没有 Git 时按完整文件夹路径。
/// 只用于分组键，调用方保留会话里的实际 cwd，不因分组改写它。
pub(super) fn project_root(cwd: &str) -> String {
    let trimmed = cwd.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let cleaned = trimmed.trim_end_matches(['/', '\\']);
    // 根目录自身也是有效路径，不能裁剪成空串后和「无项目」合并。
    let cleaned = if cleaned.is_empty() && trimmed.starts_with('/') {
        "/"
    } else {
        cleaned
    };
    let base = Path::new(cleaned);
    for dir in base.ancestors() {
        if dir.as_os_str().is_empty() {
            continue;
        }
        if std::fs::symlink_metadata(dir.join(".git")).is_ok() {
            return dir.to_string_lossy().into_owned();
        }
    }
    cleaned.to_owned()
}

/// 标题栏面包屑里的项目名：取会话 cwd 末级目录名，过长按字符截断加省略号。
fn breadcrumb_project(cwd: &str) -> String {
    const MAX_CHARS: usize = 12;
    let name = project_display_name(cwd);
    if name.chars().count() <= MAX_CHARS {
        return name.to_owned();
    }
    let head: String = name.chars().take(MAX_CHARS).collect();
    format!("{head}…")
}

/// 行尾最近活动时间：今天显示 HH:MM，昨天显示「昨天」，更早显示「N 天前」；缺失或非正时间戳不显示。
fn activity_time(ts: Option<i64>, now: &chrono::DateTime<chrono::Local>) -> Option<String> {
    let ts = ts.filter(|ts| *ts > 0)?;
    let time = chrono::DateTime::from_timestamp(ts, 0)?.with_timezone(&chrono::Local);
    let days = (now.date_naive() - time.date_naive()).num_days();
    Some(match days {
        ..=0 => time.format("%H:%M").to_string(),
        1 => "昨天".into(),
        n => format!("{n} 天前"),
    })
}

/// 侧栏会话行的状态标记，一行只显示优先级最高的一项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowStatus {
    Waiting,
    Failed,
    Running,
    Completed,
}

/// 状态优先级：等待授权 > 失败 > 运行中 > 完成对勾。
/// 运行中的那一轮 `error` 是未完成的占位文字，运行中时不由它判失败。
fn row_status(waiting: bool, running: bool, last: Option<&super::Turn>) -> Option<RowStatus> {
    let failed = last.is_some_and(|turn| !turn.error.trim().is_empty());
    let completed = last.is_some_and(super::Turn::successful);
    if waiting {
        Some(RowStatus::Waiting)
    } else if failed && !running {
        Some(RowStatus::Failed)
    } else if running {
        Some(RowStatus::Running)
    } else {
        completed.then_some(RowStatus::Completed)
    }
}

/// 侧栏行悬停用量摘要：只汇总已记录的 `Metrics`，缺失字段不当 0，也不解析旧的 usage 文本。
/// 返回不含标题的最多三条短行；完全没有计量时为空。
fn sidebar_usage_lines(turns: &[super::Turn]) -> Vec<String> {
    let mut input = (0u64, false);
    let mut output = (0u64, false);
    let mut cache_read = (0u64, false);
    let mut cache_write = (0u64, false);
    let mut requests = (0u64, false);
    let mut recorded = 0usize;
    let mut partial = false;
    for turn in turns {
        let Some(m) = turn.metrics.as_ref() else {
            partial = true;
            continue;
        };
        if m.input.is_none()
            && m.output.is_none()
            && m.cache_read.is_none()
            && m.cache_write.is_none()
            && m.requests.is_none()
        {
            partial = true;
            continue;
        }
        recorded += 1;
        let mut add = |slot: &mut (u64, bool), value: Option<u64>| {
            if let Some(value) = value {
                slot.0 = slot.0.saturating_add(value);
                slot.1 = true;
            } else {
                partial = true;
            }
        };
        add(&mut input, m.input);
        add(&mut output, m.output);
        add(&mut cache_read, m.cache_read);
        add(&mut cache_write, m.cache_write);
        add(&mut requests, m.requests);
    }
    if recorded == 0 {
        return Vec::new();
    }
    let scope = if partial {
        format!("已记录 {recorded} 轮（非完整会话总量）")
    } else {
        format!("共 {recorded} 轮")
    };
    let mut lines = vec![scope];
    let mut flow = Vec::new();
    if input.1 {
        flow.push(format!("累计输入 {}（含缓存读写）", input.0));
    }
    if output.1 {
        flow.push(format!("输出 {}", output.0));
    }
    if !flow.is_empty() {
        lines.push(flow.join(" · "));
    }
    let mut rest = Vec::new();
    if cache_read.1 {
        rest.push(format!("缓存读 {}", cache_read.0));
    }
    if cache_write.1 {
        rest.push(format!("缓存写 {}", cache_write.0));
    }
    if requests.1 {
        rest.push(format!("请求 {} 次", requests.0));
    }
    if !rest.is_empty() {
        lines.push(rest.join(" · "));
    }
    lines
}

/// 会话行与项目分组标题按密度取行高和字号；字号相对基准 14pt 随正文字号偏好等比偏移。
fn density_theme(t: Theme) -> Theme {
    let density = crate::desktop::sidebar_density();
    let shift = t.font_size - 14.;
    Theme {
        font_size: density.font_size + shift,
        row_height: density.row_height + shift,
        ..t
    }
}

/// 状态槽固定 16px，槽宽不变，状态切换不挤动标题。
fn status_slot(ui: &mut Ui<'_>, status: Option<RowStatus>, t: Theme) {
    ui.column().w(16).items_center().children(|ui| {
        match status {
            Some(RowStatus::Waiting | RowStatus::Failed | RowStatus::Running) => {
                let color = match status {
                    Some(RowStatus::Waiting) => t.warning,
                    Some(RowStatus::Failed) => t.danger,
                    _ => t.accent,
                };
                ui.column().w(6).h(6).rounded_full().bg(color).children(|_| {});
            }
            Some(RowStatus::Completed) => {
                ui.icon(Icon::Check).size(10).text_color(t.muted_foreground);
            }
            None => {}
        }
    });
}

impl Assistant {
    /// 宿主传入剩余的整块区域。窄屏历史和对话互斥，宽屏收起侧栏后释放全部宽度。
    /// 返回是否请求宿主打开现有的 AI 设置页。
    pub fn ui(&mut self, ui: &mut Ui<'_>, db: &Connection) -> bool {
        self.files.pump();
        self.git.pump(ui.waker());
        self.terminal.pump();
        let mut open_settings = false;
        let wide = ui.available_width() >= 750.;
        let t = ui.theme();
        ui.row().fill().gap(0).children(|ui| {
            if !wide && self.workspace.history_open {
                ui.column()
                    .fill()
                    .gap(10).p(16)
                    .bg(sidebar_surface(t))
                    .children(|ui| self.sidebar(ui, db, false));
                return;
            }
            if wide && !self.workspace.collapsed {
                ui.column()
                    .w(248)
                    .h_fill()
                    .gap(8)
                    .px(12).pt(16).pb(12)
                    .bg(sidebar_surface(t))
                    .children(|ui| self.sidebar(ui, db, true));
                ui.column().w(1).h_fill().bg(sidebar_edge(t)).children(|_| {});
            }
            ui.key("conversation", |ui| {
                ui.column().fill().items_center().children(|ui| {
                    ui.column().fill().max_w(920).px(if wide { 24 } else { 12 }).pt(16).pb(16).gap(10).children(|ui| {
                        open_settings = self.header(ui, db, wide);
                        if self.git.is_open() {
                            ui.key("git-panel", |ui| self.git_panel(ui));
                        }
                        if self.files.is_open() {
                            ui.key("files-panel", |ui| self.files_panel(ui));
                        }
                        if self.terminal.is_open() {
                            ui.key("terminal-panel", |ui| self.terminal_panel(ui));
                        }
                        if self.workspace.find_open() {
                            ui.key("message-find", |ui| self.message_find(ui));
                        }
                        // 阅读带与输入卡共用阅读宽度；窗口窄到放不下 560 与两侧把手时不显示把手。
                        let available = ui.available_width();
                        let (inner_w, show_handles, max_width) =
                            band_metrics(available, self.workspace.reading_width);
                        let mut left_resp = None;
                        let mut right_resp = None;
                        ui.row().fill().justify_center().children(|ui| {
                            if show_handles {
                                let response = width_handle(ui, true, self.workspace.width_drag.is_some());
                                if response.hovered() || response.pressed() {
                                    ui.set_cursor(cpui::CursorIcon::ResizeHorizontal);
                                }
                                left_resp = Some(response);
                            }
                            ui.column().w_fill().max_w(inner_w).h_fill().gap(8).children(|ui| {
                                ui.column()
                                    .fill()
                                    .gap(8)
                                    .children(|ui| self.conversation(ui, db));
                                if !self.notice.is_empty() {
                                    ui.text(&self.notice)
                                        .text_sm()
                                        .w_fill()
                                        .truncate()
                                        .tooltip(&self.notice);
                                }
                                ui.column().w_fill().gap(0).children(|ui| {
                                    ui.key(("queue", self.active), |ui| self.queued_messages(ui, db));
                                    self.composer(ui, db);
                                });
                            });
                            if show_handles {
                                let response = width_handle(ui, false, self.workspace.width_drag.is_some());
                                if response.hovered() || response.pressed() {
                                    ui.set_cursor(cpui::CursorIcon::ResizeHorizontal);
                                }
                                right_resp = Some(response);
                            }
                        });
                        self.update_width_drag(ui, left_resp, right_resp, max_width);
                    });
                });
            });
        });
        self.import_ui(ui, db);
        open_settings
    }

    /// 桌面偏好下发阅读宽度；拖拽进行中不让旧偏好覆盖实时宽度。
    pub fn set_reading_width(&mut self, width: f32) {
        if self.workspace.width_drag.is_none() {
            self.workspace.reading_width = width.max(crate::desktop::CHAT_WIDTH_MIN);
        }
    }

    /// 拖拽松手后交回新宽度给桌面写偏好；每次只取一次。
    pub fn take_reading_width_change(&mut self) -> Option<f32> {
        self.workspace.width_change.take()
    }

    #[cfg(test)]
    pub fn reading_width(&self) -> f32 {
        self.workspace.reading_width
    }

    /// 命令面板文件快速打开：按当前会话 cwd 在后台匹配路径，返回命中与是否仍在搜索。
    pub fn palette_files(&mut self, query: &str, waker: Waker) -> (Vec<String>, bool) {
        let cwd = self.git_cwd().map(str::to_owned).unwrap_or_default();
        self.files.palette_files(&cwd, query, waker)
    }

    /// 命令面板打开文件：切到对话页并展开项目文件面板预览该文件。
    pub fn open_file_in_panel(&mut self, rel: &str, waker: Waker) {
        let Some(cwd) = self.git_cwd().map(str::to_owned) else {
            return;
        };
        if self.files.is_open() && self.files.cwd() != cwd {
            self.files.close();
        }
        self.git.close();
        self.terminal.close();
        if !self.files.is_open() {
            self.files.toggle(&cwd, waker.clone());
        }
        self.files.open_tab(rel, waker);
    }

    fn update_width_drag(
        &mut self,
        ui: &mut Ui<'_>,
        left: Option<cpui::Response>,
        right: Option<cpui::Response>,
        max_width: f32,
    ) {
        let pointer = ui.pointer();
        let pressed = ui.input().pressed;
        let down = ui.input().down || pressed;
        let released = ui.input().released;
        if self.workspace.width_drag.is_none() {
            let started = left
                .as_ref()
                .is_some_and(|response| response.pressed() || (pressed && response.hovered()))
                .then_some(-1.)
                .or_else(|| {
                    right
                        .as_ref()
                        .is_some_and(|response| response.pressed() || (pressed && response.hovered()))
                        .then_some(1.)
                });
            if let (Some(side), Some((x, _))) = (started, pointer) {
                self.workspace.width_drag = Some(WidthDrag {
                    start_x: x,
                    start_width: self
                        .workspace
                        .reading_width
                        .clamp(crate::desktop::CHAT_WIDTH_MIN, max_width.max(crate::desktop::CHAT_WIDTH_MIN)),
                    side,
                    max: max_width.max(crate::desktop::CHAT_WIDTH_MIN),
                });
            }
        }
        let Some(drag) = self.workspace.width_drag else {
            return;
        };
        if let Some((x, _)) = pointer {
            let width = (drag.start_width + (x - drag.start_x) * drag.side * 2.)
                .clamp(crate::desktop::CHAT_WIDTH_MIN, drag.max);
            if (width - self.workspace.reading_width).abs() > 0.01 {
                self.workspace.reading_width = width;
                ui.request_repaint();
            }
        }
        if released || !down {
            self.workspace.width_drag = None;
            if (self.workspace.reading_width - drag.start_width).abs() > 0.01 {
                self.workspace.width_change = Some(self.workspace.reading_width);
            }
            ui.request_repaint();
        }
    }

    fn sidebar(&mut self, ui: &mut Ui<'_>, db: &Connection, wide: bool) {
        ui.row().w_fill().items_center().gap(8).drag_window().children(|ui| {
            ui.text("项目会话").font_semibold().text_size(15).w_fill();
            if ui
                .button(if wide {
                    "收起会话栏"
                } else {
                    "返回对话"
                })
                .icon(if wide { Icon::SidebarCollapsed } else { Icon::ArrowLeft }).icon_only()
                .tooltip(if wide { "收起会话栏" } else { "返回对话" })
                .small()
                .ghost()
                .clicked()
            {
                if wide {
                    self.workspace.collapsed = true;
                }
                self.workspace.history_open = false;
            }
        });
        if ui.button("新对话").icon(Icon::Plus).w_fill().primary().clicked() {
            self.select_chat(None, false);
        }
        if ui
            .button("导入会话")
            .icon(Icon::Download)
            .w_fill()
            .outline()
            .disabled(self.busy())
            .clicked()
        {
            self.open_import(ui.waker());
            ui.open_dialog(DIALOG);
        }
        if (!self.review_chat.draft.is_empty() || !self.review_chat.pictures.empty()) && ui.button("复核草稿").w_fill().clicked() {
            self.select_chat(None, true);
        }
        ui.text_input(&mut self.filter)
            .icon(Icon::Search)
            .w_fill()
            .clearable()
            .placeholder("搜索标题或消息");
        ui.segmented(&mut self.show_archived).small().aria_label("会话筛选").children(|g| {
            g.item(false, "会话记录");
            g.item(true, "已归档");
        });
        // 按最近 Git 根目录分组；没有 Git 时按完整文件夹路径，不把同名目录合并。
        // 分组键借用缓存和会话路径，避免每帧为所有匹配会话复制路径或访问文件系统。
        let query = self.filter.trim();
        let matched: Vec<usize> = self
            .history
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(i, chat)| {
                (chat.archived == self.show_archived && chat.matches(query)).then_some(i)
            })
            .collect();
        for &i in &matched {
            let path = self.history[i]
                .session
                .as_ref()
                .map_or(self.settings.cwd.as_str(), |s| s.cwd.as_str())
                .trim();
            if !self.workspace.roots.contains_key(path) {
                let root = project_root(path);
                self.workspace.roots.insert(path.to_owned(), root);
            }
        }
        let active_new_raw = (self.active.is_none() && !self.reviewing).then(|| {
            self.new_chat
                .session
                .as_ref()
                .map_or(self.settings.cwd.as_str(), |s| s.cwd.as_str())
                .trim()
                .to_owned()
        });
        if let Some(path) = active_new_raw.as_deref()
            && !self.workspace.roots.contains_key(path)
        {
            let root = project_root(path);
            self.workspace.roots.insert(path.to_owned(), root);
        }
        let mut groups = BTreeMap::<&str, Vec<usize>>::new();
        for i in matched {
            let path = self.history[i]
                .session
                .as_ref()
                .map_or(self.settings.cwd.as_str(), |s| s.cwd.as_str())
                .trim();
            let root = self
                .workspace
                .roots
                .get(path)
                .map(String::as_str)
                .unwrap_or(path);
            groups.entry(root).or_default().push(i);
        }
        // 同名项目计数只遍历一次分组键，避免每个项目再扫全部路径。
        let mut leaf_counts = HashMap::<&str, usize>::new();
        for &path in groups.keys() {
            *leaf_counts.entry(project_display_name(path)).or_default() += 1;
        }
        let mut selected = None;
        let mut new_in_project: Option<String> = None;
        let mut archive_toggle: Option<usize> = None;
        let mut delete_confirmed: Option<usize> = None;
        let t = ui.theme();
        let list_theme = density_theme(t);
        let busy = self.busy();
        let now = chrono::Local::now();
        let active_new_cwd = active_new_raw.as_deref().map(|path| {
            self.workspace
                .roots
                .get(path)
                .map(String::as_str)
                .unwrap_or(path)
        });
        ui.scroll().fill().gap(8).scrollbar_gutter().children(|ui| {
            if groups.is_empty() {
                ui.text(if !query.is_empty() {
                    "没有匹配的对话"
                } else if self.show_archived {
                    "还没有已归档的对话"
                } else {
                    "发送第一条消息后，会话会显示在这里。"
                })
                .muted()
                .text_sm()
                .w_fill();
            }
            for (&path, items) in &groups {
                ui.key(path, |ui| {
                    let folded = self.workspace.folded.contains(path) && query.is_empty();
                    let label = project_display_name(path);
                    let full = if path.is_empty() { "启动目录" } else { path };
                    let project_active = active_new_cwd == Some(path);
                    let header_bg = if project_active {
                        t.accent.alpha(if t.is_dark() { 0.14 } else { 0.08 })
                    } else {
                        t.surface.alpha(0.0)
                    };
                    // 完整路径若被同名子目录掩盖，则直接显示完整路径；同时通过 tooltip 暴露全路径。
                    let same_leaf = leaf_counts.get(label).copied().unwrap_or(0) > 1;
                    let shown = if same_leaf && !path.is_empty() {
                        full
                    } else {
                        label
                    };
                    ui.column().w_fill().gap(2).children(|ui| {
                        // 项目树头行：折叠箭头 + 文件夹图标 + 项目名 + 计数 + 就地新建对话按钮。
                        ui.row()
                            .w_fill()
                            .min_h(list_theme.row_height)
                            .gap(2)
                            .px(4)
                            .py(2)
                            .rounded_md()
                            .bg(header_bg)
                            .items_center()
                            .children(|ui| {
                                let toggle = if folded { "展开" } else { "收起" };
                                if ui
                                    .button(toggle)
                                    .icon(if folded { Icon::ChevronRight } else { Icon::ChevronDown })
                                    .icon_only()
                                    .tooltip(format!("{toggle}项目 {full}"))
                                    .aria_label(format!("{toggle}项目 {label}"))
                                    .small()
                                    .ghost()
                                    .disabled(!query.is_empty())
                                    .clicked()
                                {
                                    if folded {
                                        self.workspace.folded.remove(path);
                                    } else {
                                        self.workspace.folded.insert(path.to_owned());
                                    }
                                }
                                ui.icon(Icon::Folder).size(14).text_color(t.muted_foreground);
                                ui.text(shown)
                                    .w_fill()
                                    .truncate()
                                    .text_size(list_theme.font_size)
                                    .font_semibold()
                                    .tooltip(full);
                                ui.text(items.len().to_string())
                                    .text_size(list_theme.font_size)
                                    .muted();
                                if !self.show_archived
                                    && ui
                                        .button("新建对话")
                                        .icon(Icon::Plus)
                                        .icon_only()
                                        .tooltip(format!("在「{full}」新建对话"))
                                        .aria_label(format!("在项目 {full} 新建对话"))
                                        .small()
                                        .ghost()
                                        .clicked()
                                {
                                    new_in_project = Some(path.to_owned());
                                }
                            });
                        if folded {
                            return;
                        }
                        // 缩进子树：细分隔线 + 缩进对话行，直观体现项目-对话层级。
                        ui.row().w_fill().pl(8).gap(6).items_stretch().children(|ui| {
                            ui.column()
                                .w(1)
                                .my(3)
                                .bg(t.border.alpha(0.7))
                                .children(|_| {});
                            ui.column().w_fill().gap(4).children(|ui| {
                                for &i in items {
                                    let chat = &self.history[i];
                                    let title = chat.label();
                                    let archived = chat.archived;
                                    let provider = chat
                                        .session
                                        .as_ref()
                                        .map_or(self.settings.provider.as_str(), |s| s.provider.as_str());
                                    let agent = agent_icon::source(provider).unwrap_or(Icon::MessageSquare.into());
                                    let run = self.run.as_ref().filter(|r| r.owner == i);
                                    let status = row_status(
                                        run.is_some_and(|r| r.approval.is_some()),
                                        run.is_some(),
                                        chat.turns.last(),
                                    );
                                    let time = activity_time(chat.turns.last().and_then(|t| t.ts), &now);
                                    ui.key(i, |ui| {
                                        // 行矩形取自上一帧、指针取当帧，与 cpui 自身命中测试同源，滑过即切换尾部内容。
                                        let rect: Option<cpui::Rect> = ui.local("sidebar-row-rect", || None);
                                        let hovered = rect.is_some_and(|rect| {
                                            ui.pointer().is_some_and(|(x, y)| rect.contains(x, y))
                                        });
                                        // 导航项会按实际剩余宽度省略长标题，悬停仍能看到全名。
                                        // 选中行沿用主导航的强调色底，与用户主题联动。
                                        let mut row_theme = list_theme;
                                        if self.active == Some(i) {
                                            row_theme.muted = t.surface.mix(t.accent, if t.is_dark() { 0.26 } else { 0.16 });
                                        }
                                        let (clicked, row_response) = ui.with_theme(row_theme, |ui| {
                                            ui.row().w_fill().items_center().gap(2).children_with_response(|ui| {
                                                status_slot(ui, status, t);
                                                let mut current = self.active;
                                                let response = ui
                                                    .sidebar_item(&mut current, Some(i), title)
                                                    .icon(agent)
                                                    .response();
                                                let clicked = response.clicked();
                                                // 标题仍是无障碍提示文本；气泡可见时才汇总本行用量，不增加每帧开销。
                                                ui.tooltip_with(&response, title).children(|ui| {
                                                    ui.text(title).font_medium();
                                                    for line in sidebar_usage_lines(&chat.turns) {
                                                        ui.text(line).text_sm().muted();
                                                    }
                                                });
                                                // 行尾定宽 52px：平时显示最近活动时间，悬停换成归档/删除；长标题不被两颗常驻按钮挤压。
                                                // 操作图标与时间叠放，不悬停时透明且禁用：不占额外行高、不抢指针、不丢辅助功能节点。
                                                ui.column().w(52).items_center().children(|ui| {
                                                    ui.stack().w(52).items_center().children(|ui| {
                                                        if !hovered
                                                            && let Some(time) = time.as_deref()
                                                        {
                                                            ui.text(time)
                                                                .text_sm()
                                                                .muted()
                                                                .w_fill()
                                                                .truncate()
                                                                .text_align(Align::End);
                                                        }
                                                        let actions = ui
                                                            .row()
                                                            .w(52)
                                                            .items_center()
                                                            .justify_end()
                                                            .gap(2);
                                                        let actions = if hovered { actions } else { actions.opacity(0.0) };
                                                        actions.children(|ui| {
                                                            let action = if archived { "恢复" } else { "归档" };
                                                            if ui
                                                                .button(action)
                                                                .icon(if archived { Icon::RotateCcw } else { Icon::Archive })
                                                                .icon_only()
                                                                .small()
                                                                .ghost()
                                                                .disabled(busy || !hovered)
                                                                .tooltip(action)
                                                                .aria_label(format!("{action} {title}"))
                                                                .clicked()
                                                            {
                                                                archive_toggle = Some(i);
                                                            }
                                                            if ui
                                                                .button("删除")
                                                                .icon(Icon::Trash)
                                                                .icon_only()
                                                                .small()
                                                                .ghost()
                                                                .disabled(busy || !hovered)
                                                                .tooltip("删除")
                                                                .aria_label(format!("删除 {title}"))
                                                                .clicked()
                                                            {
                                                                ui.open_dialog(("delete-chat-row", self.workspace.generation, i));
                                                            }
                                                        });
                                                    });
                                                });
                                                clicked
                                            })
                                        });
                                        ui.local_mut("sidebar-row-rect", || None::<cpui::Rect>, |last| {
                                            *last = Some(row_response.rect());
                                        });
                                        if clicked {
                                            selected = Some(i);
                                        }
                                        let dialog = ("delete-chat-row", self.workspace.generation, i);
                                        let confirmed = ui
                                            .alert_dialog(dialog, "删除这段对话？")
                                            .description("再次点击「确认删除」将移除该对话及其全部消息，无法恢复。")
                                            .cancel("取消")
                                            .confirm("确认删除")
                                            .danger()
                                            .confirmed();
                                        if confirmed && !busy {
                                            delete_confirmed = Some(i);
                                        }
                                    });
                                }
                            });
                        });
                    });
                });
            }
        });
        if let Some(path) = new_in_project {
            self.start_project_chat(path);
        } else if let Some(i) = delete_confirmed {
            self.delete_chat(db, i);
        } else if let Some(i) = archive_toggle {
            self.toggle_archive(db, i);
        } else if let Some(i) = selected {
            self.select_chat(Some(i), false);
        }
    }

    fn toggle_archive(&mut self, db: &Connection, i: usize) {
        let Some(chat) = self.history.get_mut(i) else {
            return;
        };
        let old = chat.archived;
        chat.archived = !old;
        if !self.save(db) {
            if let Some(chat) = self.history.get_mut(i) {
                chat.archived = old;
            }
        }
    }

    /// 删除指定会话；非当前行只删除目标并修正当前索引，当前行删除后才回到新对话。
    fn delete_chat(&mut self, db: &Connection, i: usize) {
        if self.busy() || i >= self.history.len() {
            return;
        }
        let chat = self.history.remove(i);
        if self.save(db) {
            self.workspace.generation += 1;
            match self.active {
                Some(active) if active == i => self.select_chat(None, false),
                Some(active) if active > i => self.active = Some(active - 1),
                _ => {}
            }
        } else {
            self.history.insert(i, chat);
        }
    }

    /// 在指定项目目录下开始新对话。
    /// 若新对话草稿属于另一目录且非空，绝不静默覆盖或带入目标项目，先提醒用户处理。
    fn start_project_chat(&mut self, path: String) {
        let current_cwd = self
            .new_chat
            .session
            .as_ref()
            .map_or(self.settings.cwd.as_str(), |s| s.cwd.as_str())
            .trim();
        let target = path.trim();
        if (!self.new_chat.draft.trim().is_empty() || !self.new_chat.pictures.empty()) && current_cwd != target {
            let from = project_display_name(current_cwd);
            let to = project_display_name(target);
            self.notice = format!(
                "当前「{from}」还有未发送的新对话草稿，请先发送或清空后再在「{to}」新建对话。"
            );
            self.select_chat(None, false);
            return;
        }
        let mut session = self
            .new_chat
            .session
            .clone()
            .unwrap_or_else(|| self.settings.session(None));
        session.cwd = target.to_owned();
        self.new_chat.session = Some(session);
        self.notice.clear();
        self.select_chat(None, false);
    }

    fn header(&mut self, ui: &mut Ui<'_>, db: &Connection, wide: bool) -> bool {
        let cwd = if self.git.is_open() || self.files.is_open() || self.terminal.is_open() {
            self.git_cwd().map(str::to_owned)
        } else {
            None
        };
        if let Some(cwd) = &cwd {
            self.git.sync(cwd, ui.waker());
            self.files.sync(cwd, ui.waker());
            self.terminal.sync(cwd);
        } else {
            if self.git.is_open() {
                self.git.close();
            }
            if self.files.is_open() {
                self.files.close();
            }
            self.terminal.sync("");
        }
        let has_cwd = self.git_cwd().is_some();
        let t = ui.theme();
        // 标题内联编辑：Esc 取消（不保存），只在标题输入框持有焦点时拦 Esc。
        let previous_title: Option<cpui::Response> = ui.local("title-input", || None);
        if self.workspace.title_editing
            && previous_title.as_ref().is_some_and(|response| response.focused())
            && ui.key_pressed(Key::Escape)
            && ui.input().preedit.is_empty()
            && ui.take_key(Key::Escape)
        {
            self.workspace.title_editing = false;
            if let Some(i) = self.active {
                self.workspace.title_draft.clone_from(&self.history[i].title);
            }
            ui.clear_focus();
            ui.request_repaint();
        }
        let mut title_commit = false;
        let mut more_clicked = false;
        let mut title_input_response: Option<cpui::Response> = None;
        let open_settings = ui.row().w_fill().items_center().gap(6).drag_window().children(|ui| {
            if !wide || self.workspace.collapsed {
                if ui
                    .button(if wide { "展开会话栏" } else { "历史" })
                    .icon(Icon::Sidebar).icon_only().tooltip("查看项目会话")
                    .small()
                    .ghost()
                    .clicked()
                {
                    if wide {
                        self.workspace.collapsed = false;
                    } else {
                        self.workspace.history_open = true;
                    }
                }
                if ui.button("新对话").icon(Icon::Plus).small().outline().clicked() {
                    self.select_chat(None, false);
                }
            }
            if let Some(i) = self.active {
                let (title, archived, project, project_full) = {
                    let chat = &self.history[i];
                    let cwd = chat
                        .session
                        .as_ref()
                        .map_or(self.settings.cwd.as_str(), |session| session.cwd.as_str())
                        .trim();
                    (
                        chat.label().to_owned(),
                        chat.archived,
                        breadcrumb_project(cwd),
                        project_display_name(cwd).to_owned(),
                    )
                };
                if self.workspace.title_editing {
                    let input = ui
                        .text_input(&mut self.workspace.title_draft)
                        .small()
                        .w_fill()
                        .autofocus()
                        .aria_label("会话标题")
                        .placeholder("会话标题")
                        .response();
                    // 输入法合成中不提交，失焦总是提交。
                    if input.submitted() {
                        if ui.input().preedit.is_empty() {
                            title_commit = true;
                        }
                    } else if input.lost_focus() {
                        title_commit = true;
                    }
                    title_input_response = Some(input);
                } else {
                    ui.text(format!("{project} /"))
                        .text_sm()
                        .muted()
                        .truncate()
                        .tooltip(project_full.as_str());
                    // 点标题就地重命名；悬停才看得出可点。
                    let (_, title_response) = ui
                        .row()
                        .w_fill()
                        .items_center()
                        .px(2)
                        .rounded_md()
                        .hover(|style| style.bg(t.muted.alpha(0.32)))
                        .children_with_response(|ui| {
                            ui.text(title.as_str())
                                .w_fill()
                                .truncate()
                                .font_semibold()
                                .tooltip(format!("{title}\n点击重命名"));
                        });
                    if title_response.clicked() {
                        self.workspace.title_editing = true;
                        self.workspace.title_draft.clone_from(&self.history[i].title);
                        self.workspace.more = false;
                        ui.request_repaint();
                    }
                }
                if archived {
                    ui.badge("已归档").warning();
                }
                more_clicked = ui
                    .button(if self.workspace.more {
                        "收起操作"
                    } else {
                        "更多"
                    })
                    .icon(Icon::More).icon_only().tooltip("会话操作")
                    .small()
                    .ghost()
                    .clicked();
            } else {
                ui.text(if self.reviewing {
                    "复核草稿"
                } else {
                    "新会话"
                })
                .w_fill().font_semibold();
            }
            if has_cwd {
                // 面板打开时按钮改用描边态，看得出当前展开的是哪个。
                let opened = self.git.is_open();
                let button = ui
                    .button("仓库改动")
                    .icon(Icon::GitBranch)
                    .icon_only()
                    .tooltip("仓库改动")
                    .aria_label("仓库改动")
                    .small();
                let clicked = if opened { button.outline() } else { button.ghost() }.clicked();
                if clicked && let Some(cwd) = self.git_cwd().map(str::to_owned) {
                    // 顶部三个项目面板同时只留一个，避免叠起来把对话挤下去。
                    let opening = !opened;
                    self.files.close();
                    self.terminal.close();
                    self.git.toggle(&cwd, ui.waker());
                    if opening {
                        self.workspace.more = false;
                    }
                }
            }
            if has_cwd {
                let opened = self.files.is_open();
                let button = ui
                    .button("项目文件")
                    .icon(Icon::Folder)
                    .icon_only()
                    .tooltip("项目文件")
                    .aria_label("项目文件")
                    .small();
                let clicked = if opened { button.outline() } else { button.ghost() }.clicked();
                if clicked && let Some(cwd) = self.git_cwd().map(str::to_owned) {
                    let opening = !opened;
                    self.git.close();
                    self.terminal.close();
                    self.files.toggle(&cwd, ui.waker());
                    if opening {
                        self.workspace.more = false;
                    }
                }
            }
            if has_cwd {
                let opened = self.terminal.is_open();
                let button = ui
                    .button("运行命令")
                    .icon(Icon::Terminal)
                    .icon_only()
                    .tooltip("运行命令")
                    .aria_label("运行命令")
                    .small();
                let clicked = if opened { button.outline() } else { button.ghost() }.clicked();
                if clicked && let Some(cwd) = self.git_cwd().map(str::to_owned) {
                    let opening = !opened;
                    self.git.close();
                    self.files.close();
                    self.terminal.toggle(&cwd, ui.waker());
                    if opening {
                        self.workspace.more = false;
                    }
                }
            }
            ui.button("AI 设置").icon(Icon::Settings).icon_only().small().ghost()
                .tooltip("AI 设置").clicked()
        });
        ui.local_mut("title-input", || None::<cpui::Response>, |last| *last = title_input_response);
        // 标题提交/取消在头部行之后处理：需要整块 `self` 写库；点「更多」时也先落盘内联草稿。
        if title_commit || (more_clicked && self.workspace.title_editing) {
            if let Some(i) = self.active {
                self.commit_title(db, i);
            }
        }
        if more_clicked {
            if let Some(i) = self.active {
                self.workspace.more = !self.workspace.more;
                self.workspace.title_editing = false;
                self.workspace.title_draft.clone_from(&self.history[i].title);
                if self.workspace.more {
                    self.git.close();
                    self.files.close();
                    self.terminal.close();
                }
            }
        }
        if self.workspace.more
            && let Some(i) = self.active
        {
            let busy = self.busy();
            let archived = self.history[i].archived;
            let mut save_title = false;
            let mut toggle_archive = false;
            let dialog = ("delete-chat", self.workspace.generation, i);
            ui.column()
                .w_fill()
                .gap(8)
                .p(10)
                .rounded(14)
                .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
                .border(1, t.border.alpha(0.85))
                .children(|ui| {
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.text_input(&mut self.workspace.title_draft).small().w_fill();
                        save_title = ui.button("保存标题").small().outline().clicked();
                    });
                    ui.row().w_fill().flex_wrap().gap(6).children(|ui| {
                        if ui.button("复制 Markdown").small().ghost().clicked() {
                            ui.copy_text(self.history[i].markdown());
                        }
                        if ui
                            .button(if archived { "恢复" } else { "归档" })
                            .small()
                            .outline()
                            .disabled(busy)
                            .clicked()
                        {
                            toggle_archive = true;
                        }
                        if ui.button("删除").small().danger().disabled(busy).clicked() {
                            ui.open_dialog(dialog);
                        }
                    });
                });
            // 危险确认默认聚焦取消，避免连续回车误删。
            let remove = ui.alert_dialog(dialog, "删除这段对话？")
                .description("再次点击「确认删除」将移除该对话及其全部消息，无法恢复。")
                .cancel("取消").confirm("确认删除").danger().confirmed() && !busy;
            // 失败时保留原会话、输入和折叠状态，避免下一次保存误提交失败的操作。
            if remove {
                self.delete_chat(db, i);
            } else if toggle_archive {
                self.toggle_archive(db, i);
            } else if save_title {
                // 旧入口仍按点击就写库，不因标题没改而省掉这次保存。
                let old = std::mem::replace(&mut self.history[i].title, self.workspace.title_draft.clone());
                if !self.save(db) {
                    self.history[i].title = old;
                }
            }
        }
        open_settings
    }

    /// 内联标题提交：空标题或未变化不保存；保存失败回滚旧标题并在提示行说明。
    fn commit_title(&mut self, db: &Connection, i: usize) {
        self.workspace.title_editing = false;
        if i >= self.history.len() {
            return;
        }
        let next = self.workspace.title_draft.trim().to_owned();
        let old = self.history[i].title.clone();
        if next.is_empty() || next == old.trim() {
            self.workspace.title_draft = old;
            return;
        }
        self.history[i].title = next;
        if self.save(db) {
            self.workspace.title_draft.clone_from(&self.history[i].title);
        } else {
            self.history[i].title = old.clone();
            self.workspace.title_draft = old;
            self.notice = "标题保存失败，已恢复原标题".into();
        }
    }

    fn git_cwd(&self) -> Option<&str> {
        let chat = self.chat();
        let cwd = chat
            .session
            .as_ref()
            .map_or(self.settings.cwd.as_str(), |session| session.cwd.as_str())
            .trim();
        (!cwd.is_empty()).then_some(cwd)
    }

    fn git_panel(&mut self, ui: &mut Ui<'_>) {
        self.git.pump(ui.waker());
        let scroll_hunk = self.git.take_hunk_scroll();
        let (mut action, body) = {
            let panel = &self.git;
            let t = ui.theme();
            ui.column()
                .w_fill()
                .gap(8)
                .p(10)
                .rounded(14)
                .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
                .border(1, t.border.alpha(0.85))
                .children_with_response(|ui| git_panel_content(ui, panel, t, scroll_hunk))
        };
        // 键盘 n/p 只在改动页、指针停在面板上且输入区没拿焦点时生效，不影响打字。
        let editor_focused = ui
            .local("chat-editor", || None::<cpui::Response>)
            .is_some_and(|editor| editor.focused());
        if action.navigate.is_none()
            && action.keyboard_target.is_some()
            && self.git.tab() == git::GitTab::Changes
            && body.hovered()
            && !editor_focused
        {
            let forward = if ui.shortcut_pressed(crate::desktop::configured_shortcut("git.next_hunk")) {
                Some(true)
            } else if ui.shortcut_pressed(crate::desktop::configured_shortcut("git.previous_hunk")) {
                Some(false)
            } else {
                None
            };
            if let Some(forward) = forward
                && let Some(key) = action.keyboard_target.take()
            {
                action.navigate = Some((key, forward));
            }
        }
        if let Some(tab) = action.tab {
            self.git.set_tab(tab, ui.waker());
        }
        if action.refresh {
            self.git.refresh(ui.waker());
        }
        if let Some((group, file)) = action.toggle {
            self.git.toggle_file(group, &file, ui.waker());
        }
        if let Some((key, forward)) = action.navigate {
            self.git.navigate_hunk(key, forward, ui.waker());
        }
    }

    fn files_panel(&mut self, ui: &mut Ui<'_>) {
        self.files.pump();
        self.files.poll(ui.waker());
        // 只在面板展开时每 2 秒回一次界面：文件变化靠 mtime 比对，不常驻线程。
        ui.request_repaint_after(files::POLL_INTERVAL);
        let t = ui.theme();
        let window_h = ui.window_size().1;
        // 目录树与文件预览共享窗口一半的高度预算，再预留卡片内边距、顶行与间隔。
        let content_budget = (window_h * 0.5 - 64.).max(96.);
        let tree_max = (window_h * 0.28).min(content_budget * 0.6).max(48.);
        // 预览上方的标签栏、「目录」行与查找条从预览预算里扣，半个窗高的约束不变。
        let search_open = self.files.search_open();
        let tabs_h = if !search_open && !self.files.tabs().is_empty() { 30. } else { 0. };
        let toc_max = if self.files.toc_open() { 30. + files::TOC_MAX_HEIGHT } else { 30. };
        let find_max = if self.files.find_open() { 30. } else { 0. };
        let preview_max = (content_budget - tree_max - toc_max - find_max - tabs_h).max(48.);
        let action = ui
            .column()
            .w_fill()
            .gap(8)
            .p(10)
            .rounded(14)
            .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
            .border(1, t.border.alpha(0.85))
            .children(|ui| {
                let mut action = FilesPanelAction::default();
                files_panel_header(ui, &self.files, &mut action, t);
                if self.files.search_open() {
                    self.files.search_ui(ui, (content_budget - 40.).max(48.));
                } else {
                    if matches!(self.files.dir_state(""), Some(DirState::Ready(_))) {
                        ui.scroll().w_fill().max_h(tree_max).children(|ui| {
                            ui.column().w_fill().gap(8).children(|ui| {
                                files_tree(ui, &self.files, "", 0, &mut action, t);
                            });
                        });
                    }
                    if !self.files.tabs().is_empty() {
                        ui.column().w_fill().h(1).bg(t.border.alpha(0.6)).children(|_| {});
                        files_tab_bar(ui, &self.files, &mut action, t);
                    }
                    if self.files.has_preview() {
                        ui.column().w_fill().h(1).bg(t.border.alpha(0.6)).children(|_| {});
                        self.files.find_ui(ui);
                        self.files.toc_ui(ui);
                        self.files.preview(ui, preview_max);
                    }
                }
                if let Some(notice) = self.files.notice() {
                    ui.text(notice)
                        .text_sm()
                        .muted()
                        .w_fill()
                        .truncate()
                        .tooltip(notice);
                }
                action
            });
        if action.search_toggle {
            self.files.toggle_search();
        }
        if let Some(rel) = action.dir {
            self.files.toggle_dir(&rel, ui.waker());
        }
        if let Some(rel) = action.file {
            self.files.toggle_file(&rel, ui.waker());
        }
        if let Some(rel) = action.select_tab {
            self.files.select_tab(&rel, ui.waker());
        }
        if let Some(rel) = action.close_tab {
            self.files.close_tab(&rel, ui.waker());
        }
        if action.close_all {
            self.files.close_all_tabs();
        }
        if let Some((from, to)) = action.tab_order {
            self.files.move_tab(from, to);
        }
        if let Some(rel) = action.reveal {
            self.files.reveal(&rel, ui.waker());
        }
        if let Some(rel) = action.open {
            self.files.open_default(&rel, ui.waker());
        }
    }

    fn terminal_panel(&mut self, ui: &mut Ui<'_>) {
        self.terminal.pump();
        let t = ui.theme();
        let window_h = ui.window_size().1;
        let previous_input: Option<cpui::Response> = ui.local("terminal-input", || None);
        let history_delta = match previous_input.as_ref().filter(|response| response.focused()) {
            Some(response) => {
                if ui.key_pressed_on(response, Key::Up) && ui.take_key(Key::Up) {
                    -1
                } else if ui.key_pressed_on(response, Key::Down) && ui.take_key(Key::Down) {
                    1
                } else {
                    0
                }
            }
            None => 0,
        };
        if history_delta != 0 {
            self.terminal.history_step(history_delta);
        }
        // Esc 只关查找不杀进程：仅在查找框持有焦点时拦下 Esc，后续输入区不再收到它。
        let previous_search: Option<cpui::Response> = ui.local("terminal-search", || None);
        if previous_search.as_ref().is_some_and(|response| response.focused())
            && ui.key_pressed(Key::Escape)
            && ui.input().preedit.is_empty()
            && ui.take_key(Key::Escape)
        {
            self.terminal.close_search();
            ui.clear_focus();
            ui.request_repaint();
        }
        let tabs: Vec<(String, bool)> = (0..self.terminal.tab_count())
            .map(|index| {
                (
                    self.terminal.tab_name(index).unwrap_or_default().to_owned(),
                    index == self.terminal.active_tab(),
                )
            })
            .collect();
        let tab_count = tabs.len();
        let status_label = self.terminal.status_label().unwrap_or_else(|| "未启动".into());
        let running = self.terminal.is_running();
        let exited = matches!(self.terminal.status(), super::terminal::Status::Exited(_));
        let notice = self.terminal.notice().map(str::to_owned);
        let truncated = self.terminal.truncated();
        let mut matches = self.terminal.matches();
        let mut action = TerminalPanelAction::default();
        let mut area = None;
        let mut input_response: Option<cpui::Response> = None;
        let mut search_response: Option<cpui::Response> = None;
        ui.column()
            .w_fill()
            .gap(8)
            .p(10)
            .rounded(14)
            .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
            .border(1, t.border.alpha(0.85))
            .children(|ui| {
                ui.row().w_fill().items_center().gap(4).flex_wrap().children(|ui| {
                    for (index, (name, is_active)) in tabs.iter().enumerate() {
                        let switch = if *is_active {
                            ui.button(name.as_str())
                                .small()
                                .outline()
                                .aria_label(format!("切换到 {name}"))
                                .clicked()
                        } else {
                            ui.button(name.as_str())
                                .small()
                                .ghost()
                                .aria_label(format!("切换到 {name}"))
                                .clicked()
                        };
                        if switch {
                            action.select_tab = Some(index);
                        }
                        let close_tip = format!("关闭 {name}");
                        if ui
                            .button(close_tip.as_str())
                            .icon(Icon::Close)
                            .icon_only()
                            .small()
                            .ghost()
                            .aria_label(close_tip.as_str())
                            .tooltip(close_tip.as_str())
                            .clicked()
                        {
                            action.close_tab = Some(index);
                        }
                    }
                    if ui
                        .button("新建终端")
                        .icon(Icon::Plus)
                        .small()
                        .ghost()
                        .aria_label("新建终端")
                        .tooltip("新建终端")
                        .clicked()
                    {
                        action.new_tab = true;
                    }
                });
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    let search_input = ui
                        .text_input(self.terminal.search_mut())
                        .small()
                        .w_fill()
                        .icon(Icon::Search)
                        .aria_label("搜索输出")
                        .placeholder("搜索输出")
                        .response();
                    if search_input.changed() {
                        self.terminal.reset_search_current();
                        ui.request_repaint();
                    }
                    // 回车切到下一命中；在写文字框之前拦下，避免回车被当成输入。
                    if search_input.focused()
                        && ui.key_pressed(Key::Enter)
                        && ui.input().preedit.is_empty()
                        && ui.take_key(Key::Enter)
                    {
                        self.terminal.search_next();
                        ui.request_repaint();
                    }
                    search_response = Some(search_input);
                    // 两个开关只在开启时描边强调，不弹窗；非法正则依靠下方就地警示行。
                    let case = ui
                        .button("区分大小写")
                        .small()
                        .aria_label("区分大小写")
                        .tooltip("区分大小写");
                    let case = if self.terminal.search_case_sensitive() { case.outline() } else { case.ghost() };
                    if case.clicked() {
                        self.terminal.toggle_search_case_sensitive();
                        ui.request_repaint();
                    }
                    let regex = ui
                        .button("正则")
                        .small()
                        .aria_label("正则")
                        .tooltip("按正则表达式匹配");
                    let regex = if self.terminal.search_regex() { regex.outline() } else { regex.ghost() };
                    if regex.clicked() {
                        self.terminal.toggle_search_regex();
                        ui.request_repaint();
                    }
                });
                if self.terminal.search_active() || matches.invalid.is_some() {
                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                        match matches.invalid.as_deref() {
                            Some(reason) => {
                                ui.text(format!("正则无效：{reason}"))
                                    .text_sm()
                                    .text_color(t.warning)
                                    .w_fill()
                                    .truncate()
                                    .tooltip(reason);
                            }
                            None => {
                                ui.text(format!("命中 {} 行", matches.total())).text_sm().muted();
                                ui.text(format!("{}/{}", matches.current_number(), matches.total()))
                                    .text_sm()
                                    .muted()
                                    .tabular_nums(true);
                                ui.text("回车切到下一命中 · Esc 关闭查找")
                                    .text_sm()
                                    .muted()
                                    .w_fill()
                                    .truncate();
                            }
                        }
                    });
                }
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    ui.text(status_label.as_str())
                        .text_sm()
                        .text_color(if running { t.accent } else { t.muted_foreground })
                        .w_fill()
                        .truncate()
                        .tooltip(status_label.as_str());
                    if exited
                        && ui.button("重新启动").small().outline().aria_label("重新启动").clicked()
                    {
                        action.restart = true;
                    }
                    if ui
                        .button("中断 Ctrl+C")
                        .small()
                        .ghost()
                        .disabled(!running)
                        .aria_label("中断 Ctrl+C")
                        .tooltip("向当前标签发送 Ctrl+C")
                        .clicked()
                    {
                        action.interrupt = true;
                    }
                });
                ui.text("行式终端：不支持 vim/htop 等全屏光标应用")
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate()
                    .tooltip("行式终端：不支持 vim/htop 等全屏光标应用");
                if let Some(notice) = notice.as_deref() {
                    ui.text(notice)
                        .text_sm()
                        .text_color(t.warning)
                        .w_fill()
                        .truncate()
                        .tooltip(notice);
                }
                if truncated {
                    ui.text("输出过长，仅显示末尾").text_sm().text_color(t.warning).w_fill();
                }
                // 无查找时显示整个尾部输出，有查找时只列命中行；正则非法时仍展示全部输出。
                let showing_all = !self.terminal.search_active() || matches.invalid.is_some();
                if !self.terminal.output().is_empty() && (showing_all || !matches.lines.is_empty()) {
                    let output_max_h = window_h * 0.5;
                    let lines: Vec<String> = if showing_all {
                        self.terminal.output().lines().map(str::to_owned).collect()
                    } else {
                        std::mem::take(&mut matches.lines)
                    };
                    let current = (!showing_all).then_some(matches.current);
                    let scroll_current = !showing_all && self.terminal.take_scroll_current();
                    let (_, response) = ui
                        .scroll()
                        .w_fill()
                        .max_h(output_max_h)
                        .children_with_response(|ui| {
                            ui.column().w_fill().children(|ui| {
                                for (index, line) in lines.iter().enumerate() {
                                    // 当前命中行加底色；切换命中后把该行滚进视口。
                                    let row = ui.row().w_fill();
                                    let row = if current == Some(index) {
                                        row.bg(t.accent.alpha(0.22)).rounded(4).px(2)
                                    } else {
                                        row
                                    };
                                    let (_, row_response) = row.children_with_response(|ui| {
                                        ui.text(line.as_str()).mono().text_sm().w_fill().truncate();
                                    });
                                    if scroll_current && current == Some(index) {
                                        ui.scroll_into_view(&row_response);
                                    }
                                }
                            });
                        });
                    area = Some(response);
                }
                if tab_count == 0 {
                    ui.text("终端未启动。点击「新建终端」或直接输入命令。")
                        .text_sm()
                        .muted()
                        .w_fill()
                        .truncate()
                        .tooltip("终端未启动。点击「新建终端」或直接输入命令。");
                }
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    let can_send = !self.terminal.command().trim().is_empty();
                    let input = ui
                        .text_input(self.terminal.command_mut())
                        .small()
                        .w_fill()
                        .placeholder("在当前目录运行命令")
                        .aria_label("终端命令")
                        .response();
                    if input.submitted() {
                        action.send = true;
                    }
                    if ui
                        .button("发送")
                        .small()
                        .primary()
                        .disabled(!can_send)
                        .aria_label("发送")
                        .clicked()
                    {
                        action.send = true;
                    }
                    if ui
                        .button("停止")
                        .small()
                        .ghost()
                        .disabled(!running)
                        .aria_label("停止")
                        .clicked()
                    {
                        action.stop = true;
                    }
                    input_response = Some(input);
                });
            });
        ui.local_mut("terminal-input", || None::<cpui::Response>, |last| *last = input_response);
        ui.local_mut("terminal-search", || None::<cpui::Response>, |last| *last = search_response);
        if let Some(area) = area
            && self.terminal.take_scroll_end()
        {
            ui.scroll_to_end(&area);
        }
        if let Some(index) = action.select_tab {
            self.terminal.select_tab(index);
        }
        if let Some(index) = action.close_tab {
            self.terminal.close_tab(index);
        }
        if action.new_tab {
            self.terminal.new_tab(ui.waker());
        }
        if action.restart {
            self.terminal.restart(ui.waker());
        }
        if action.interrupt {
            self.terminal.interrupt();
        }
        if action.stop {
            self.terminal.stop();
        }
        if action.send {
            self.terminal.send(ui.waker());
        }
    }

    fn conversation(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        if let Some(i) = self.active {
            let activity = self.run.as_ref().filter(|r| r.owner == i).map(super::Flight::status);
            // 命中序号按全局序号夹紧：轮次内容变了而命中还没重算时不越界。
            let find = self.workspace.find.as_ref().map(|state| messages::Find {
                query: &state.query,
                active: state.active.min(state.hits.len().saturating_sub(1)),
                hits: (state.scanned.0 == state.query).then_some(state.hits.as_slice()),
            });
            // 大纲轨道高亮跟随当前命中所在的轮次。
            let active_turn = self
                .workspace
                .find
                .as_ref()
                .filter(|state| !state.query.is_empty())
                .and_then(|state| {
                    let active = state.active.min(state.hits.len().saturating_sub(1));
                    state.hits.get(active).copied()
                });
            let chat = &mut self.history[i];
            chat.view.active_turn = active_turn;
            if ui.key(("messages", self.workspace.generation, i), |ui| {
                let cwd = chat.session.as_ref().map_or(self.settings.cwd.as_str(), |session| session.cwd.as_str());
                chat.view.show(ui, &chat.turns, &mut chat.draft, &mut chat.pictures, &mut self.thumbs, db, self.settings.folds, activity, cwd, find.as_ref())
            }) {
                self.focus_input = true;
            }
            let run_code = chat.view.take_run_code();
            let retry_index = chat.view.retry.take();
            let branch_index = chat.view.branch_from.take();
            let cwd = chat.session.as_ref().map_or(self.settings.cwd.clone(), |session| session.cwd.clone());
            if let Some(code) = run_code {
                if !cwd.is_empty() {
                    self.git.close();
                    self.files.close();
                    if !self.terminal.is_open() {
                        self.terminal.toggle(&cwd, ui.waker());
                    }
                    self.terminal.run_snippet(&code, ui.waker());
                }
            }
            if let Some(index) = retry_index
                && let Err(e) = self.retry(db, index)
            {
                self.notice = e;
            }
            if let Some(index) = branch_index
                && let Err(e) = self.branch_from(db, i, index)
            {
                self.notice = e;
            }
        } else if self.reviewing {
            empty_hint(
                ui,
                "核对后再发送",
                "复核草稿独立发送，不带入其他会话的消息。",
            );
        } else {
            let t = ui.theme();
            ui.column().fill().justify_center().items_center().gap(12).children(|ui| {
                ui.column().w(48).h(48).rounded(16).items_center().justify_center()
                    .bg(t.accent.alpha(if t.is_dark() { 0.16 } else { 0.10 })).children(|ui| {
                        ui.icon(Icon::Sparkle).size(26).text_color(t.accent);
                    });
                ui.text("今天想解决什么问题？").text_size(22).font_semibold();
                ui.column().max_w(420).items_center().children(|ui| {
                    ui.text(if !self.new_chat.draft.is_empty() || !self.new_chat.pictures.empty() {
                        "补充问题细节，确认后发送。"
                    } else if self.history.is_empty() {
                        "还没有对话，试试从下面的示例开始。"
                    } else {
                        "从历史会话继续，或在下方开始新对话。"
                    })
                        .text_sm().muted().w_fill().text_align(Align::Center);
                });
                if self.new_chat.draft.is_empty() && self.new_chat.pictures.empty() {
                    ui.row().gap(8).flex_wrap().children(|ui| {
                        for (icon, label, prompt) in [
                            (Icon::Code, "解释代码", "请解释下面这段代码的作用和关键步骤：\n"),
                            (Icon::Terminal, "排查报错", "请根据下面的报错分析原因，给出验证步骤：\n"),
                            (Icon::FileText, "整理要点", "请提炼下面内容的关键结论和待办事项：\n"),
                        ] {
                            if ui.button(label).icon(icon).outline().clicked() {
                                self.new_chat.draft = prompt.into();
                                self.focus_input = true;
                            }
                        }
                    });
                }
            });
        }
    }
    /// 消息区查找栏：查询即计数，回车或上下按钮循环跳命中，Esc 只关查找。
    fn message_find(&mut self, ui: &mut Ui<'_>) {
        let Some(index) = self.active else {
            self.workspace.close_find();
            return;
        };
        let turns = &self.history[index].turns;
        let Some(state) = self.workspace.find.as_mut() else { return };
        // 只在查询词、轮数或末轮回答内容变了才重扫正文，长会话不每帧逐轮匹配。
        let query_changed = state.scanned.0 != state.query;
        let turns_changed = state.scanned.1 != turns.len();
        let answer = (!state.query.is_empty())
            .then(|| turns.last().map_or(0, |turn| messages::markdown::content_hash(&turn.answer)));
        if query_changed || turns_changed || answer.is_some_and(|answer| state.last_answer != answer) {
            if query_changed || turns_changed {
                state.hits = messages::find_hits(turns, &state.query);
                state.scanned = (state.query.clone(), turns.len());
            } else {
                // 回答变化只重算最后一轮，前面的命中直接沿用；命中按下标有序。
                let index = turns.len() - 1;
                let count = messages::find_hits(std::slice::from_ref(&turns[index]), &state.query).len();
                let keep = state.hits.partition_point(|&hit| hit < index);
                state.hits.truncate(keep);
                state.hits.extend(std::iter::repeat_n(index, count));
            }
            state.last_answer = answer.unwrap_or(0);
            state.active = if query_changed {
                0
            } else {
                state.active.min(state.hits.len().saturating_sub(1))
            };
        }
        let t = ui.theme();
        let total = state.hits.len();
        let mut step = None;
        let mut close = false;
        ui.row().w_fill().items_center().gap(4).children(|ui| {
            let input = ui
                .row()
                .w_fill()
                .items_center()
                .h(30)
                .px(8)
                .rounded(9)
                .bg(t.surface)
                .border(1, t.border)
                .focus_within(|s| s.ring(3, t.ring))
                .children(|ui| {
                    ui.text_input(&mut state.query)
                        .w_fill()
                        .unframed()
                        .small()
                        .icon(Icon::Search)
                        .aria_label("会话内查找")
                        .placeholder("在当前会话里查找")
                        .response()
                });
            if input.submitted() {
                let shift = ui.input().shift
                    || ui.input().shortcuts.contains(&Shortcut::new(Key::Enter).shift());
                step = Some(!shift);
            }
            if std::mem::take(&mut state.focus) {
                ui.focus(&input);
            }
            let count = if state.query.is_empty() {
                "0/0".to_owned()
            } else if total == 0 {
                "无结果".to_owned()
            } else {
                format!("{}/{total}", state.active + 1)
            };
            let ink = if total == 0 && !state.query.is_empty() { t.danger } else { t.muted_foreground };
            ui.text(count).text_sm().tabular_nums(true).text_color(ink);
            if ui
                .button("上一个命中")
                .icon(Icon::ChevronUp)
                .icon_only()
                .small()
                .ghost()
                .disabled(total == 0)
                .tooltip("上一个命中")
                .clicked()
            {
                step = Some(false);
            }
            if ui
                .button("下一个命中")
                .icon(Icon::ChevronDown)
                .icon_only()
                .small()
                .ghost()
                .disabled(total == 0)
                .tooltip("下一个命中")
                .clicked()
            {
                step = Some(true);
            }
            if ui
                .button("关闭查找")
                .icon(Icon::Close)
                .icon_only()
                .small()
                .ghost()
                .tooltip("关闭查找 · Esc")
                .clicked()
            {
                close = true;
            }
        });
        // 先于输入区抢下 Esc：查找打开时 Esc 只关查找，不停止当前生成。
        if ui.key_pressed(Key::Escape) && ui.take_key(Key::Escape) {
            close = true;
        }
        if let Some(forward) = step {
            state.active = cycle_hit(state.active, total, forward);
            ui.request_repaint();
        }
        if close {
            self.workspace.close_find();
        }
    }
}

impl Chat {
    pub(super) fn label(&self) -> &str {
        if self.title.trim().is_empty() {
            "未命名对话"
        } else {
            self.title.trim()
        }
    }
    fn matches(&self, query: &str) -> bool {
        self.label().contains(query)
            || self.turns.iter().any(|turn| {
                turn.question.contains(query)
                    || turn.answer.contains(query)
                    || turn.error.contains(query)
                    || turn.provider.contains(query)
            })
    }
}


#[derive(Default)]
struct TerminalPanelAction {
    select_tab: Option<usize>,
    close_tab: Option<usize>,
    new_tab: bool,
    restart: bool,
    interrupt: bool,
    stop: bool,
    send: bool,
}

#[derive(Default)]
struct GitPanelAction {
    tab: Option<git::GitTab>,
    refresh: bool,
    toggle: Option<(git::Group, git::File)>,
    // 按钮绑定各自文件；键盘 n/p 只选已展开且可显示有效差异的文件。
    navigate: Option<(git::FileKey, bool)>,
    keyboard_target: Option<git::FileKey>,
}

fn pr_section(ui: &mut Ui<'_>, pr: Option<&git::PrState>, t: Theme) {
    match pr {
        Some(git::PrState::Ready(pr)) => pr_card(ui, pr, t),
        Some(git::PrState::Loading) => {
            ui.text("正在读取 PR 状态…").text_sm().muted().w_fill().truncate();
        }
        Some(git::PrState::None) => {
            ui.text("未找到关联 PR")
                .text_sm()
                .muted()
                .w_fill()
                .truncate()
                .tooltip("未找到关联 PR");
        }
        Some(git::PrState::Unavailable(message)) => {
            ui.text(message)
                .text_sm()
                .muted()
                .w_fill()
                .truncate()
                .tooltip(message.as_str());
        }
        None => {}
    }
}

fn pr_card(ui: &mut Ui<'_>, pr: &git::PullRequest, t: Theme) {
    let heading = pr.heading();
    let details = format!("{heading}\n{} → {}\n{}", pr.head, pr.base, pr.url);
    let state_label = pr.state_label();
    let summary = pr.checks.summary();
    ui.column()
        .w_fill()
        .gap(4)
        .px(8)
        .py(6)
        .rounded(9)
        .bg(t.surface.mix(t.background, 0.15).alpha(if t.is_dark() { 0.55 } else { 0.65 }))
        .border(1, t.border.alpha(0.6))
        .children(|ui| {
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                ui.icon(Icon::GitPullRequest).size(14).text_color(t.muted_foreground);
                ui.text(&heading)
                    .text_sm()
                    .font_semibold()
                    .w_fill()
                    .truncate()
                    .tooltip(details.as_str());
                let lifecycle = ui.badge(state_label);
                let _ = match state_label {
                    "草稿" => lifecycle.warning(),
                    "已合并" => lifecycle.primary(),
                    "已关闭" => lifecycle.danger(),
                    _ => lifecycle.primary(),
                };
                let checks = ui.badge(pr.checks.badge());
                let _ = if pr.checks.fail > 0 {
                    checks.danger()
                } else if pr.checks.pending > 0 {
                    checks.warning()
                } else if pr.checks.total() > 0 {
                    checks.success()
                } else {
                    checks
                };
            });
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                ui.text(format!("评审：{}", pr.review.label())).text_sm().muted();
                ui.text(&summary)
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate()
                    .tooltip(summary.as_str());
            });
        });
}

/// 只读提交历史图：最多 4 条泳道，行高 26，圆点半径 4.4；列表限高半窗，不挤压对话区。
fn git_history_content(ui: &mut Ui<'_>, panel: &git::Panel, t: Theme) {
    match panel.history() {
        None | Some(git::HistoryState::Loading) => {
            ui.text("正在读取提交历史…").text_sm().muted().w_fill();
        }
        Some(git::HistoryState::Error(error)) => {
            ui.text(error)
                .text_sm()
                .muted()
                .w_fill()
                .truncate()
                .tooltip(error.as_str());
        }
        Some(git::HistoryState::Ready(graph)) => {
            if graph.rows.is_empty() {
                ui.text("还没有提交记录").text_sm().muted().w_fill();
                return;
            }
            let max_h = (ui.window_size().1 * 0.5).max(120.);
            ui.scroll().w_fill().max_h(max_h).children(|ui| {
                ui.column().w_fill().gap(0.).children(|ui| {
                    for row in &graph.rows {
                        git_history_row(ui, row, t);
                    }
                    if graph.truncated {
                        ui.text(format!("仅显示最近 {} 条提交", git::MAX_HISTORY_COMMITS))
                            .text_sm()
                            .muted()
                            .w_fill();
                    }
                });
            });
        }
    }
}

fn git_history_row(ui: &mut Ui<'_>, row: &git::HistoryRow, t: Theme) {
    let graph_w = git::HISTORY_LANE_SPACING * git::HISTORY_MAX_LANES as f32;
    ui.row()
        .w_fill()
        .items_center()
        .gap(6.)
        .h(git::HISTORY_ROW_HEIGHT)
        .children(|ui| {
            ui.canvas(graph_w, git::HISTORY_ROW_HEIGHT).paint(|p| {
                let th = *p.theme();
                let mid = git::HISTORY_ROW_HEIGHT / 2.;
                let x = |lane: usize| lane as f32 * git::HISTORY_LANE_SPACING + git::HISTORY_LANE_SPACING / 2.;
                let line = th.muted_foreground.alpha(0.55);
                for (lane, active) in row.side.iter().enumerate() {
                    if *active {
                        p.line((x(lane), 0.), (x(lane), git::HISTORY_ROW_HEIGHT), 1.6, line);
                    }
                }
                let cx = x(row.lane);
                if row.incoming {
                    p.line((cx, 0.), (cx, mid), 1.6, line);
                }
                if row.continues {
                    p.line((cx, mid), (cx, git::HISTORY_ROW_HEIGHT), 1.6, line);
                }
                for &lane in &row.merges {
                    let px = x(lane);
                    p.line((cx, mid), (px, mid), 1.6, line);
                    p.line((px, mid), (px, git::HISTORY_ROW_HEIGHT), 1.6, line);
                }
                let dot = if row.head {
                    th.accent
                } else if row.merge {
                    th.foreground.mix(th.accent, 0.45)
                } else {
                    th.foreground.alpha(0.75)
                };
                let r = git::HISTORY_DOT_RADIUS;
                p.rounded(cpui::Rect::new(cx - r, mid - r, r * 2., r * 2.), r, dot);
                if row.merge {
                    p.circle((cx, mid), r + 1.2, 1.2, dot.alpha(0.7));
                }
            });
            ui.text(&row.commit.short)
                .mono()
                .text_sm()
                .w(54.)
                .truncate()
                .text_color(t.muted_foreground)
                .tooltip(row.commit.hash.as_str());
            let detail = format!(
                "{} · {} · {}",
                row.commit.subject, row.commit.author, row.commit.time
            );
            ui.text(&row.commit.subject)
                .text_sm()
                .w_fill()
                .truncate()
                .tooltip(detail.as_str());
            ui.text(&row.commit.time)
                .text_sm()
                .muted()
                .truncate();
        });
}

fn status_color(status: char, t: Theme) -> Color {
    match status {
        'A' => t.success,
        'D' => t.danger,
        'M' | 'R' | 'C' | 'T' | 'U' => t.warning,
        _ => t.muted_foreground,
    }
}

fn git_panel_content(ui: &mut Ui<'_>, panel: &git::Panel, t: Theme, scroll_hunk: bool) -> GitPanelAction {
    let mut action = GitPanelAction::default();
    ui.row().w_fill().items_center().gap(8).children(|ui| {
        for (tab, label) in [(git::GitTab::Changes, "改动"), (git::GitTab::History, "历史")] {
            let button = ui.button(label).small().aria_label(label).tooltip(if tab == git::GitTab::History {
                "只读提交历史图"
            } else {
                "工作区改动"
            });
            let clicked = if panel.tab() == tab { button.outline() } else { button.ghost() }.clicked();
            if clicked && panel.tab() != tab {
                action.tab = Some(tab);
            }
        }
        match panel.status() {
            Some(StatusState::Ready(status)) => {
                ui.icon(Icon::GitBranch).size(14).text_color(t.muted_foreground);
                ui.text(&status.branch)
                    .font_semibold()
                    .w_fill()
                    .truncate()
                    .tooltip(status.branch.as_str());
                if let Some((ahead, behind)) = status.upstream {
                    ui.text(format!("+{ahead} −{behind}"))
                        .text_sm()
                        .muted()
                        .tooltip(format!("领先上游 {ahead} 个提交，落后 {behind} 个提交"));
                }
            }
            Some(StatusState::Loading) | None => {
                ui.text("正在读取仓库状态…").text_sm().muted().w_fill();
            }
            Some(StatusState::Error(error)) => {
                ui.text(error)
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate()
                    .tooltip(error.as_str());
            }
        }
        if ui
            .button("刷新")
            .icon(Icon::Refresh)
            .small()
            .ghost()
            .tooltip("刷新仓库状态")
            .clicked()
        {
            action.refresh = true;
        }
    });
    if panel.tab() == git::GitTab::History {
        git_history_content(ui, panel, t);
        return action;
    }
    let max_h = (ui.window_size().1 * 0.5).max(120.);
    // 页签切换栏固定在滚动区外，长差异只在内容区滚动，高度随窗口自适应。
    ui.scroll()
        .w_fill()
        .max_h(max_h)
        .gap(8)
        .children(|ui| git_changes_content(ui, panel, t, scroll_hunk, &mut action));
    action
}

fn git_changes_content(
    ui: &mut Ui<'_>,
    panel: &git::Panel,
    t: Theme,
    scroll_hunk: bool,
    action: &mut GitPanelAction,
) {
    pr_section(ui, panel.pr(), t);
    let Some(StatusState::Ready(status)) = panel.status() else {
        return;
    };
    if status.is_clean() {
        ui.text("工作区干净").text_sm().muted().w_fill();
        return;
    }
    let active = panel.active_file();
    for (group, files) in [
        (Group::Staged, &status.staged),
        (Group::Unstaged, &status.unstaged),
        (Group::Untracked, &status.untracked),
    ] {
        if files.is_empty() {
            continue;
        }
        ui.text(group.label())
            .text_sm()
            .font_semibold()
            .muted()
            .w_fill();
        for file in files {
            let key = file.key(group);
            let expanded = panel.is_expanded(&key);
            let row = ui
                .row()
                .w_fill()
                .items_center()
                .gap(8)
                .px(4)
                .py(3)
                .rounded(6)
                .hover(|s| s.bg(t.muted.alpha(0.35)));
            let (_, response) = row.children_with_response(|ui| {
                ui.text(file.status.to_string())
                    .mono()
                    .text_sm()
                    .text_color(status_color(file.status, t));
                let path = file.display_path();
                ui.text(&path)
                    .text_sm()
                    .w_fill()
                    .truncate()
                    .tooltip(path.as_str());
            });
            if response.clicked() {
                action.toggle = Some((group, file.clone()));
            }
            if !expanded {
                continue;
            }
            if group == Group::Untracked {
                ui.text("未跟踪文件").text_sm().muted().w_fill();
                continue;
            }
            match panel.diff(&key) {
                Some(DiffState::Ready(changes)) if changes.is_empty() => {
                    ui.text("没有可显示的文本差异").text_sm().muted().w_fill();
                }
                Some(DiffState::Ready(changes)) if git::pure_placeholder(changes) => {
                    ui.text("已达到差异读取上限").text_sm().muted().w_fill();
                }
                Some(DiffState::Ready(changes)) => {
                    // 换文件或差异重新读取后块数可能变少，索引按块数夹紧再取首行。
                    let index = panel.hunk_index(&key).min(changes.len() - 1);
                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                        if ui
                            .button("上一块")
                            .icon(Icon::ChevronUp)
                            .small()
                            .ghost()
                            .aria_label("上一块")
                            .clicked()
                        {
                            action.navigate = Some((key.clone(), false));
                        }
                        if ui
                            .button("下一块")
                            .icon(Icon::ChevronDown)
                            .small()
                            .ghost()
                            .aria_label("下一块")
                            .clicked()
                        {
                            action.navigate = Some((key.clone(), true));
                        }
                        // 块序号与首行来自 hunk 头 `@@ -a,b +c,d @@`，与展开的全文同一份数据。
                        ui.text(format!(
                            "第 {}/{} 块 · 第 {} 行",
                            index + 1,
                            changes.len(),
                            changes[index].start
                        ))
                        .text_sm()
                        .muted();
                    });
                    for (at, change) in changes.iter().enumerate() {
                        let (_, block) = ui.column().w_fill().children_with_response(|ui| change.show(ui));
                        if scroll_hunk && active.is_some_and(|target| target == &key) && at == index {
                            ui.scroll_into_view(&block);
                        }
                    }
                    let target = action.keyboard_target.is_none() || active == Some(&key);
                    if target {
                        action.keyboard_target = Some(key);
                    }
                }
                Some(DiffState::Error(error)) => {
                    ui.text(error)
                        .text_sm()
                        .muted()
                        .w_fill()
                        .truncate()
                        .tooltip(error.as_str());
                }
                None => {
                    ui.text("正在读取差异…").text_sm().muted().w_fill();
                }
            }
        }
    }
}


#[derive(Default)]
struct FilesPanelAction {
    search_toggle: bool,
    dir: Option<String>,
    file: Option<String>,
    select_tab: Option<String>,
    close_tab: Option<String>,
    close_all: bool,
    tab_order: Option<(usize, usize)>,
    reveal: Option<String>,
    open: Option<String>,
}

fn files_panel_header(
    ui: &mut Ui<'_>,
    panel: &files::Panel,
    action: &mut FilesPanelAction,
    t: Theme,
) {
    ui.row().w_fill().items_center().gap(6).children(|ui| {
        ui.icon(Icon::FolderOpen).size(14).text_color(t.muted_foreground);
        match panel.dir_state("") {
            Some(DirState::Ready(_)) => {
                let name = project_display_name(panel.cwd());
                ui.text(name)
                    .font_semibold()
                    .w_fill()
                    .truncate()
                    .tooltip(panel.cwd());
            }
            Some(DirState::Loading) | None => {
                ui.text("正在读取目录…").text_sm().muted().w_fill();
            }
            Some(DirState::Error(error)) => {
                ui.text(error)
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate()
                    .tooltip(error.as_str());
            }
        }
        let opened = panel.search_open();
        let button = ui
            .button("搜索内容")
            .icon(Icon::Search)
            .icon_only()
            .small()
            .aria_label("搜索内容")
            .tooltip("搜索项目内容");
        let clicked = if opened { button.outline() } else { button.ghost() }.clicked();
        if clicked {
            action.search_toggle = true;
        }
    });
}

/// 已打开文件标签：可拖动排序，标签内 × 关闭，右侧一键关闭全部。
fn files_tab_bar(
    ui: &mut Ui<'_>,
    panel: &files::Panel,
    action: &mut FilesPanelAction,
    t: Theme,
) {
    let active = panel.selected().map(str::to_owned);
    let mut tabs: Vec<String> = panel.tabs().to_vec();
    let mut select = None;
    let mut close = None;
    ui.row().w_fill().items_center().gap(4).children(|ui| {
        let moved = ui
            .reorderable(&mut tabs, |rel| rel.clone())
            .row()
            .gap(4.)
            .w_fill()
            .show(|ui, rel, response| {
                let name = Path::new(rel.as_str())
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(rel.as_str())
                    .to_owned();
                let selected = active.as_deref() == Some(rel.as_str());
                let row = ui
                    .row()
                    .items_center()
                    .gap(4.)
                    .px(6.)
                    .py(2.)
                    .rounded(6.);
                let row = if selected {
                    row.bg(t.accent.alpha(if t.is_dark() { 0.22 } else { 0.12 }))
                } else {
                    row.hover(|s| s.bg(t.muted.alpha(0.35)))
                };
                row.children(|ui| {
                    ui.text(&name)
                        .text_sm()
                        .truncate()
                        .tooltip(rel.as_str());
                    let tip = format!("关闭 {name}");
                    if ui
                        .button(tip.as_str())
                        .icon(Icon::Close)
                        .icon_only()
                        .small()
                        .ghost()
                        .aria_label(tip.as_str())
                        .tooltip(tip.as_str())
                        .clicked()
                    {
                        close = Some(rel.clone());
                    }
                });
                if response.clicked() {
                    select = Some(rel.clone());
                }
            });
        if let Some((from, to)) = moved {
            action.tab_order = Some((from, to));
        }
        if ui
            .button("关闭全部文件")
            .icon(Icon::Close)
            .icon_only()
            .small()
            .ghost()
            .aria_label("关闭全部文件")
            .tooltip("关闭全部文件")
            .clicked()
        {
            action.close_all = true;
        }
    });
    if close.is_some() {
        action.close_tab = close;
    } else if let Some(rel) = select {
        action.select_tab = Some(rel);
    }
}

fn files_tree(
    ui: &mut Ui<'_>,
    panel: &files::Panel,
    rel: &str,
    depth: usize,
    action: &mut FilesPanelAction,
    t: Theme,
) {
    let Some(state) = panel.dir_state(rel) else {
        return;
    };
    match state {
        DirState::Loading => {
            ui.text("正在读取目录…")
                .text_sm()
                .muted()
                .w_fill()
                .ml(4. + depth as f32 * 14.);
        }
        DirState::Error(error) => {
            ui.text(error)
                .text_sm()
                .muted()
                .w_fill()
                .truncate()
                .tooltip(error.as_str())
                .ml(4. + depth as f32 * 14.);
        }
        DirState::Ready(entries) => {
            if entries.is_empty() {
                ui.text(if rel.is_empty() { "目录为空" } else { "空目录" })
                    .text_sm()
                    .muted()
                    .w_fill()
                    .ml(4. + depth as f32 * 14.);
                return;
            }
            for entry in entries {
                files_entry(ui, panel, entry, depth, action, t);
            }
        }
    }
}

fn files_entry(
    ui: &mut Ui<'_>,
    panel: &files::Panel,
    entry: &Entry,
    depth: usize,
    action: &mut FilesPanelAction,
    t: Theme,
) {
    let indent = 4. + depth as f32 * 14.;
    if entry.is_dir {
        let expanded = panel.is_expanded(&entry.rel);
        let row = ui
            .row()
            .w_fill()
            .items_center()
            .gap(6)
            .pl(indent)
            .pr(4.)
            .py(2.)
            .rounded(6)
            .hover(|s| s.bg(t.muted.alpha(0.35)));
        let (_, response) = row.children_with_response(|ui| {
            ui.icon(if expanded { Icon::ChevronDown } else { Icon::ChevronRight })
                .size(14)
                .text_color(t.muted_foreground);
            ui.icon(if expanded { Icon::FolderOpen } else { Icon::Folder })
                .size(14)
                .text_color(t.muted_foreground);
            ui.text(&entry.name)
                .text_sm()
                .w_fill()
                .truncate()
                .tooltip(entry.rel.as_str());
        });
        if response.clicked() {
            action.dir = Some(entry.rel.clone());
        }
        if expanded {
            files_tree(ui, panel, &entry.rel, depth + 1, action, t);
        }
    } else {
        let selected = panel.selected() == Some(entry.rel.as_str());
        let row = ui
            .row()
            .w_fill()
            .items_center()
            .gap(6)
            .pl(indent)
            .pr(4.)
            .py(2.)
            .rounded(6);
        let row = if selected {
            row.bg(t.accent.alpha(if t.is_dark() { 0.18 } else { 0.10 }))
        } else {
            row.hover(|s| s.bg(t.muted.alpha(0.35)))
        };
        let (_, response) = row.children_with_response(|ui| {
            ui.icon(Icon::FileText)
                .size(14)
                .text_color(if selected { t.accent } else { t.muted_foreground });
            ui.text(&entry.name)
                .text_sm()
                .w_fill()
                .truncate()
                .tooltip(entry.rel.as_str());
            if ui
                .button("在访达中显示")
                .icon(Icon::FolderOpen)
                .icon_only()
                .tooltip("在访达中显示")
                .aria_label("在访达中显示")
                .small()
                .ghost()
                .clicked()
            {
                action.reveal = Some(entry.rel.clone());
            }
            if ui
                .button("用默认应用打开")
                .icon(Icon::ArrowUpRight)
                .icon_only()
                .tooltip("用默认应用打开")
                .aria_label("用默认应用打开")
                .small()
                .ghost()
                .clicked()
            {
                action.open = Some(entry.rel.clone());
            }
        });
        if response.clicked() {
            action.file = Some(entry.rel.clone());
        }
    }
}

const BAND_HANDLE_WIDTH: f32 = 16.;

/// 阅读带宽度与把手布局：可用宽度够放下最小宽度加两侧 16px 命中区时才显示把手。
fn band_metrics(available: f32, width: f32) -> (f32, bool, f32) {
    let available = available.max(1.);
    if available > crate::desktop::CHAT_WIDTH_MIN + BAND_HANDLE_WIDTH * 2. {
        let max = (available - BAND_HANDLE_WIDTH * 2.).max(crate::desktop::CHAT_WIDTH_MIN);
        (width.clamp(crate::desktop::CHAT_WIDTH_MIN, max), true, max)
    } else {
        (available, false, available)
    }
}

/// 两侧 16px 隐形命中区：默认不画任何东西，悬停或拖拽时才画细轨与圆点手柄。
fn width_handle(ui: &mut Ui<'_>, left: bool, dragging: bool) -> cpui::Response {
    ui.canvas(BAND_HANDLE_WIDTH, cpui::Sizing::FILL)
        .track_pointer()
        .aria_label(if left {
            "拖动调整阅读宽度（左侧）"
        } else {
            "拖动调整阅读宽度（右侧）"
        })
        .paint(|p| {
            let (w, h) = p.size();
            let active = dragging || p.response().hovered() || p.response().pressed();
            if active && h > 0. {
                let th = *p.theme();
                // 细轨贴近内容一侧：左把手的轨在右缘，右把手的轨在左缘。
                let x = if left { w - 4. } else { 4. };
                p.rounded(cpui::Rect::new(x, 8., 1., (h - 16.).max(0.)), 0.5, th.accent.alpha(0.55));
                p.rounded(cpui::Rect::new(x - 1.5, (h / 2. - 18.).max(0.), 4., 36.), 2., th.accent);
            }
        })
}

pub(super) fn empty_hint(ui: &mut Ui<'_>, title: &str, description: &str) {
    ui.column()
        .fill()
        .justify_center()
        .items_center()
        .gap(8)
        .children(|ui| {
            ui.heading(title);
            ui.text(description)
                .w_fill()
                .text_sm()
                .muted()
                .text_align(Align::Center);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::Session;
    use crate::store;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{App, Context, Offscreen, Theme};
    use rusqlite::Connection;

    struct SidebarApp {
        assistant: Assistant,
        db: Connection,
    }
    impl App for SidebarApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let assistant = &mut self.assistant;
            let db = &self.db;
            ui.column().w(980).h_fill().children(|ui| {
                assistant.ui(ui, db);
            });
        }
    }

    fn click_button(ctx: &mut Context, target: &mut Offscreen, app: &mut SidebarApp, label: &str) {
        let id = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(id, n)| {
                (n.role() == Role::Button && (n.label() == Some(label) || n.value() == Some(label)))
                    .then_some(id)
            })
            .unwrap_or_else(|| panic!("找不到按钮 {label:?}"));
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        }));
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    /// 把指针移到侧栏某行中央：行尾图标只在悬停时出现，与真实移动一致需重绘两帧。
    fn hover_link(ctx: &mut Context, target: &mut Offscreen, app: &mut SidebarApp, label: &str) {
        let rect = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(_, n)| {
                (n.role() == Role::Link && n.label() == Some(label))
                    .then(|| n.bounds())
                    .flatten()
            })
            .unwrap_or_else(|| panic!("找不到侧栏行 {label:?}"));
        ctx.input.pointer = Some((
            ((rect.x0 + rect.x1) / 2.0) as f32,
            ((rect.y0 + rect.y1) / 2.0) as f32,
        ));
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    fn turn(question: &str, answer: &str, error: &str) -> super::super::Turn {
        super::super::Turn {
            question: question.into(),
            answer: answer.into(),
            error: error.into(),
            ..Default::default()
        }
    }

    #[test]
    fn row_status_ranks_waiting_failure_running_then_completion() {
        let done = turn("问", "答", "");
        let failed = turn("问", "答", "旧错误");
        let pending = super::super::Turn::pending("问".into(), &Session::default());
        assert_eq!(row_status(true, true, Some(&pending)), Some(RowStatus::Waiting));
        assert_eq!(row_status(true, false, Some(&failed)), Some(RowStatus::Waiting));
        // 运行中的那一轮 error 是占位文字，不算失败。
        assert_eq!(row_status(false, true, Some(&pending)), Some(RowStatus::Running));
        assert_eq!(row_status(false, true, Some(&failed)), Some(RowStatus::Running));
        assert_eq!(row_status(false, false, Some(&failed)), Some(RowStatus::Failed));
        assert_eq!(row_status(false, false, Some(&done)), Some(RowStatus::Completed));
        assert_eq!(row_status(false, false, None), None);
        assert_eq!(row_status(false, false, Some(&super::super::Turn::default())), None);
    }

    #[test]
    fn activity_time_formats_today_yesterday_and_days_ago() {
        use chrono::TimeZone;
        let local = |text: &str| {
            chrono::Local
                .from_local_datetime(&chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap())
                .single()
                .unwrap()
        };
        let now = local("2025-03-15 12:00");
        assert_eq!(activity_time(Some(local("2025-03-15 09:05").timestamp()), &now).as_deref(), Some("09:05"));
        assert_eq!(activity_time(Some(local("2025-03-14 23:30").timestamp()), &now).as_deref(), Some("昨天"));
        assert_eq!(activity_time(Some(local("2025-03-12 08:00").timestamp()), &now).as_deref(), Some("3 天前"));
        assert_eq!(activity_time(None, &now), None);
        assert_eq!(activity_time(Some(0), &now), None, "timestamp 为 0 不伪造时间");
    }

    #[test]
    fn breadcrumb_project_truncates_long_folder_names() {
        assert_eq!(breadcrumb_project("/work/项目甲"), "项目甲");
        assert_eq!(breadcrumb_project("  "), "启动目录", "空 cwd 回退到启动目录");
        let exact = format!("/work/{}", "目录名".repeat(4));
        assert_eq!(breadcrumb_project(&exact), "目录名".repeat(4), "12 个字符不截断");
        let long = format!("/work/{}", "长名字项目".repeat(4));
        let crumb = breadcrumb_project(&long);
        assert_eq!(crumb.chars().count(), 13, "截断 12 个字符加省略号");
        assert!(crumb.ends_with('…'));
    }

    fn nodes_text(ctx: &Context) -> String {
        ctx.accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn pointer_click_rect(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut SidebarApp,
        rect: cpui::accesskit::Rect,
    ) {
        ctx.input.pointer = Some((
            ((rect.x0 + rect.x1) / 2.0) as f32,
            ((rect.y0 + rect.y1) / 2.0) as f32,
        ));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, app);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    /// 点顶部标题栏里的标题文字（取 y 坐标最小的一处，避开侧栏同名行）。
    fn click_header_title(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut SidebarApp,
        title: &str,
    ) {
        let rect = ctx
            .accessibility()
            .nodes
            .into_iter()
            .filter(|(_, n)| n.role() == Role::Label && n.value() == Some(title))
            .filter_map(|(_, n)| n.bounds())
            .min_by(|a, b| a.y0.total_cmp(&b.y0))
            .unwrap_or_else(|| panic!("找不到标题 {title:?}\n{}", nodes_text(ctx)));
        pointer_click_rect(ctx, target, app, rect);
    }

    fn title_input_node(ctx: &Context) -> Option<cpui::accesskit::Node> {
        ctx.accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("会话标题"))
            .map(|(_, n)| n.clone())
    }

    fn set_title_input(
        ctx: &mut Context,
        target: &mut Offscreen,
        app: &mut SidebarApp,
        value: &str,
    ) {
        let id = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, n)| n.label() == Some("会话标题") && n.supports_action(Action::SetValue))
            .unwrap_or_else(|| panic!("找不到标题输入框\n{}", nodes_text(ctx)))
            .0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::SetValue,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: Some(cpui::accesskit::ActionData::Value(value.into())),
        }));
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    fn press_key(ctx: &mut Context, target: &mut Offscreen, app: &mut SidebarApp, key: cpui::Key) {
        ctx.input.push_key(key);
        ctx.frame(target, app);
        ctx.frame(target, app);
    }

    #[test]
    fn density_theme_applies_three_specs_and_follows_global_font_size() {
        let base = Theme::light().with_font_size(14.);
        for (index, expected) in [
            (0, (28., 13.)),
            (1, (32., 13.5)),
            (2, (36., 14.)),
        ] {
            crate::desktop::set_sidebar_density_for_test(index);
            let themed = density_theme(base);
            assert_eq!((themed.row_height, themed.font_size), expected, "密度档 {index}");
        }
        crate::desktop::set_sidebar_density_for_test(crate::desktop::SIDEBAR_DENSITY_DEFAULT);
        let large = density_theme(Theme::light().with_font_size(20.));
        assert_eq!((large.row_height, large.font_size), (38., 19.5), "字号偏移随正文字号同步");
    }

    #[test]
    fn sidebar_density_changes_session_row_height_and_header_title_size() {
        let mut previous_header = 0.0;
        for (index, row_height, expected_font) in [(0, 28., 13.), (1, 32., 13.5), (2, 36., 14.)] {
            crate::desktop::set_sidebar_density_for_test(index);
            let db = Connection::open_in_memory().unwrap();
            store::init(&db).unwrap();
            let assistant = Assistant {
                history: vec![Chat {
                    title: "密度样本".into(),
                    turns: vec![turn("问", "答", "")],
                    session: Some(Session {
                        cwd: "/work/项目甲".into(),
                        provider: "pi".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                active: Some(0),
                ..Default::default()
            };
            let mut theme = Theme::light().with_font_size(14.);
            theme.motion = 0.0;
            let mut ctx = Context::new(theme);
            let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
            let mut app = SidebarApp { assistant, db };
            for _ in 0..2 {
                ctx.frame(&mut target, &mut app);
            }
            let link = ctx.accessibility().nodes.iter()
                .find(|(_, n)| n.role() == Role::Link && n.label() == Some("密度样本"))
                .and_then(|(_, n)| n.bounds())
                .expect("缺少会话行");
            assert!(
                ((link.y1 - link.y0) - row_height as f64).abs() < 0.6,
                "密度档 {index} 会话行高应为 {row_height}，实际 {}",
                link.y1 - link.y0
            );
            let header = ctx.accessibility().nodes.iter()
                .find(|(_, n)| n.role() == Role::Label && n.value() == Some("项目甲"))
                .and_then(|(_, n)| n.bounds())
                .expect("缺少项目分组标题");
            let header_height = header.y1 - header.y0;
            assert!(
                header_height >= expected_font as f64 - 0.01 && header_height <= expected_font as f64 + 6.0,
                "密度档 {index} 项目标题字号应接近 {expected_font}，实际文本高度 {header_height}"
            );
            if index > 0 {
                assert!(header_height >= previous_header, "项目标题高度应随密度档递增");
            }
            previous_header = header_height;
        }
        crate::desktop::set_sidebar_density_for_test(crate::desktop::SIDEBAR_DENSITY_DEFAULT);
    }

    #[test]
    #[ignore = "生成三档密度截图到 target/verification/b5-density/"]
    fn sidebar_density_snapshot() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/b5-density");
        std::fs::create_dir_all(&dir).unwrap();
        let chat = |title: &str, cwd: &str| Chat {
            title: title.into(),
            turns: vec![turn("问", "答", "")],
            session: Some(Session {
                cwd: cwd.into(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        for (dark, mode) in [(false, "light"), (true, "dark")] {
            for (index, name) in [(0, "compact"), (1, "standard"), (2, "comfortable")] {
                crate::desktop::set_sidebar_density_for_test(index);
                let db = Connection::open_in_memory().unwrap();
                store::init(&db).unwrap();
                let assistant = Assistant {
                    history: vec![
                        chat("整理常用命令与快捷键", "/work/项目甲"),
                        chat("检查本周提交与界面细节", "/work/项目甲"),
                        chat("长标题用于观察右侧时间与截断是否稳当", "/work/项目乙"),
                    ],
                    active: Some(1),
                    ..Default::default()
                };
                let mut theme = if dark { Theme::dark() } else { Theme::light() }.with_font_size(14.);
                theme.motion = 0.0;
                let mut ctx = Context::new(theme);
                let mut target = Offscreen::new(980.0, 640.0, 1.0).unwrap();
                let mut app = SidebarApp { assistant, db };
                for _ in 0..3 {
                    ctx.frame(&mut target, &mut app);
                }
                let snap = target.snapshot();
                let rgba: Vec<u8> = snap.pixels.iter().flat_map(|p| {
                    let [a, r, g, b] = p.to_be_bytes();
                    [r, g, b, a]
                }).collect();
                std::fs::write(
                    dir.join(format!("sidebar-{name}-{mode}.png")),
                    cpui_render::png::encode(snap.width, snap.height, &rgba),
                ).unwrap();
            }
        }
        crate::desktop::set_sidebar_density_for_test(crate::desktop::SIDEBAR_DENSITY_DEFAULT);
    }

    #[test]
    fn sidebar_row_shows_activity_time_and_swaps_to_actions_on_hover() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let now = chrono::Local::now().timestamp();
        let expected = activity_time(Some(now - 2 * 86400), &chrono::Local::now()).unwrap();
        let chat = |title: &str, ts: Option<i64>| Chat {
            title: title.into(),
            turns: vec![super::super::Turn {
                question: "问".into(),
                answer: "答".into(),
                ts,
                ..Default::default()
            }],
            session: Some(Session {
                cwd: "/work/项目甲".into(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![chat("旧对话", Some(now - 2 * 86400)), chat("无时间", None)],
            active: Some(0),
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }

        let text = nodes_text(&ctx);
        assert!(text.contains(&expected), "行尾应显示最近活动时间 {expected:?}\n{text}");
        assert_eq!(text.matches(&expected).count(), 1, "timestamp 缺失的行不伪造时间\n{text}");
        let time_rect = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.value() == Some(expected.as_str()))
            .and_then(|(_, n)| n.bounds())
            .expect("时间文字应有边界");
        assert!(time_rect.x1 - time_rect.x0 > 10.0, "时间文字被挤成零宽：{time_rect:?}");

        // 悬停时行尾时间换成归档/删除图标。
        hover_link(&mut ctx, &mut target, &mut app, "旧对话");
        let text = nodes_text(&ctx);
        assert!(!text.contains(&expected), "悬停后应换成操作图标\n{text}");
        assert!(
            ctx.accessibility().nodes.iter().any(|(_, n)| {
                n.role() == Role::Button && n.label() == Some("归档 旧对话")
            }),
            "悬停后缺少归档按钮"
        );
    }

    #[test]
    fn sidebar_usage_lines_sum_recorded_metrics_only() {
        let metrics = |input, output, cache_read, cache_write, requests| super::super::Turn {
            metrics: Some(super::super::Metrics {
                input,
                output,
                cache_read,
                cache_write,
                context_used: None,
                context_limit: None,
                mcp: 0,
                requests,
                cost: None,
            }),
            ..Default::default()
        };
        // 旧记录只有 usage 文本，不当成数值；缺请求字段不补 0，明确 0 照常相加。
        let old = super::super::Turn {
            usage: "1.2k tokens".into(),
            ..Default::default()
        };
        let lines = sidebar_usage_lines(&[
            old,
            metrics(Some(0), Some(0), None, Some(30), Some(0)),
            metrics(Some(100), Some(50), Some(80), None, None),
        ]);
        assert_eq!(lines, vec![
            "已记录 2 轮（非完整会话总量）".to_string(),
            "累计输入 100（含缓存读写） · 输出 50".to_string(),
            "缓存读 80 · 缓存写 30 · 请求 0 次".to_string(),
        ]);
        assert!(lines.iter().all(|line| !line.contains("1.2k")));

        // 全字段齐全的完整会话不加「已记录」。
        let full = sidebar_usage_lines(&[
            metrics(Some(10), Some(2), Some(4), Some(1), Some(1)),
            metrics(Some(20), Some(3), Some(5), Some(2), Some(2)),
        ]);
        assert_eq!(full, vec![
            "共 2 轮".to_string(),
            "累计输入 30（含缓存读写） · 输出 5".to_string(),
            "缓存读 9 · 缓存写 3 · 请求 3 次".to_string(),
        ]);

        // 字段全部缺失时不显示任何用量（不把缺失当 0）。
        assert!(sidebar_usage_lines(&[super::super::Turn {
            usage: "旧文本".into(),
            ..Default::default()
        }]).is_empty());
        assert!(sidebar_usage_lines(&[metrics(None, None, None, None, None)]).is_empty());
        assert!(sidebar_usage_lines(&[]).is_empty());

        // 只有请求字段记录为 0 时仍显示 0，其它缺失字段不补。
        let zero_request = sidebar_usage_lines(&[metrics(None, None, None, None, Some(0))]);
        assert_eq!(zero_request, vec![
            "已记录 1 轮（非完整会话总量）".to_string(),
            "请求 0 次".to_string(),
        ]);

        // 极大值相加用饱和加法，不溢出。
        let saturated = sidebar_usage_lines(&[
            metrics(Some(u64::MAX), Some(0), Some(0), Some(0), Some(1)),
            metrics(Some(10), Some(0), Some(0), Some(0), Some(1)),
        ]);
        assert!(saturated[1].contains(&u64::MAX.to_string()), "{saturated:?}");
    }

    #[test]
    fn sidebar_usage_tooltip_shows_only_while_hovered_and_keeps_link_click() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let chat = |title: &str, turns: Vec<super::super::Turn>| Chat {
            title: title.into(),
            turns,
            session: Some(Session {
                cwd: "/work/项目甲".into(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let title = "一条很长的会话标题用于核对悬停气泡保留完整标题";
        let plain = super::super::Turn {
            question: "问".into(),
            answer: "答".into(),
            ..Default::default()
        };
        let measured = super::super::Turn {
            question: "问".into(),
            answer: "答".into(),
            usage: "旧版文字用量".into(),
            metrics: Some(super::super::Metrics {
                input: Some(9000),
                output: Some(500),
                cache_read: Some(6300),
                cache_write: None,
                context_used: None,
                context_limit: None,
                mcp: 0,
                requests: None,
                cost: None,
            }),
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![
                chat(title, vec![plain.clone(), measured]),
                chat("无计量会话", vec![plain]),
            ],
            active: Some(0),
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        let base = std::time::Instant::now();
        ctx.input.time = Some(base);
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        let link_rect = |ctx: &Context, label: &str| {
            ctx.accessibility()
                .nodes
                .into_iter()
                .find_map(|(_, n)| {
                    (n.role() == Role::Link && n.label() == Some(label))
                        .then(|| n.bounds())
                        .flatten()
                })
                .unwrap_or_else(|| panic!("找不到侧栏行 {label:?}"))
        };
        let hover = |ctx: &mut Context,
                     target: &mut Offscreen,
                     app: &mut SidebarApp,
                     label: &str,
                     at: std::time::Instant| {
            let rect = link_rect(ctx, label);
            let pos = (
                ((rect.x0 + rect.x1) / 2.0) as f32,
                ((rect.y0 + rect.y1) / 2.0) as f32,
            );
            for offset in [0, 120] {
                ctx.input.pointer = Some(pos);
                ctx.input.time = Some(at + std::time::Duration::from_millis(offset));
                ctx.frame(target, app);
            }
        };

        hover(&mut ctx, &mut target, &mut app, title, base);
        let text = nodes_text(&ctx);
        assert!(text.contains("已记录 1 轮（非完整会话总量）"), "气泡应显示已记录用量\n{text}");
        assert!(text.contains("累计输入 9000（含缓存读写） · 输出 500"), "{text}");
        assert!(text.contains("缓存读 6300"), "{text}");
        assert!(!text.contains("请求 0 次") && !text.contains("请求 1 次"), "未记录请求不补 0\n{text}");
        assert!(!text.contains("旧版文字用量"), "不从旧 usage 文本推值\n{text}");
        assert!(ctx.accessibility().nodes.iter().any(|(_, n)| n.role() == Role::Tooltip));
        assert!(text.matches(title).count() >= 2, "气泡里应保留完整标题\n{text}");
        let link_node = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(_, n)| (n.role() == Role::Link && n.label() == Some(title)).then_some(n))
            .expect("缺少会话链接节点");
        // 无障碍名称保留完整标题，用量明细不写入节点描述。
        assert_eq!(link_node.label(), Some(title));
        assert!(link_node.description().is_none());

        // 指针离开后气泡关闭，不再出现用量行。
        ctx.input.pointer = None;
        ctx.input.time = Some(base + std::time::Duration::from_millis(160));
        ctx.frame(&mut target, &mut app);
        let text = nodes_text(&ctx);
        assert!(!text.contains("累计输入 9000"), "离开后气泡应关闭\n{text}");

        // 没有任何计量的会话只显示标题。
        hover(&mut ctx, &mut target, &mut app, "无计量会话", base + std::time::Duration::from_millis(200));
        let text = nodes_text(&ctx);
        assert!(!text.contains("累计输入") && !text.contains("已记录"), "无计量只显示标题\n{text}");

        // 接入气泡后点击侧栏行仍切换会话。
        let rect = link_rect(&ctx, "无计量会话");
        pointer_click_rect(&mut ctx, &mut target, &mut app, rect);
        assert_eq!(app.assistant.active, Some(1), "点击侧栏行应切换会话");
    }

    #[test]
    fn header_breadcrumb_and_inline_rename_commit_cancel_and_rollback() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let assistant = Assistant {
            history: vec![Chat {
                title: "甲对话".into(),
                turns: vec![turn("问", "答", "")],
                session: Some(Session {
                    cwd: "/work/项目甲".into(),
                    provider: "pi".into(),
                    ..Default::default()
                }),
                ..Default::default()
            }],
            active: Some(0),
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        let text = nodes_text(&ctx);
        assert!(text.contains("项目甲 /"), "缺少项目面包屑\n{text}");
        assert!(text.contains("甲对话"));

        // 点标题就地编辑，输入框带入原标题；Enter 提交并写库。
        click_header_title(&mut ctx, &mut target, &mut app, "甲对话");
        let input = title_input_node(&ctx).expect("点标题后应出现就地编辑输入框");
        assert_eq!(input.value(), Some("甲对话"));
        set_title_input(&mut ctx, &mut target, &mut app, "新标题");
        assert_eq!(app.assistant.workspace.title_draft, "新标题");
        press_key(&mut ctx, &mut target, &mut app, cpui::Key::Enter);
        assert_eq!(app.assistant.history[0].title, "新标题");
        assert!(!app.assistant.workspace.title_editing);
        assert!(title_input_node(&ctx).is_none(), "提交后应退出编辑态");
        assert_eq!(
            store::get::<serde_json::Value>(&app.db, "aiChatSessions").unwrap()[0]["title"],
            "新标题"
        );

        // Esc 取消：不保存改动，退出编辑态。
        click_header_title(&mut ctx, &mut target, &mut app, "新标题");
        assert!(title_input_node(&ctx).is_some());
        set_title_input(&mut ctx, &mut target, &mut app, "取消改");
        press_key(&mut ctx, &mut target, &mut app, cpui::Key::Escape);
        assert_eq!(app.assistant.history[0].title, "新标题");
        assert_eq!(app.assistant.workspace.title_draft, "新标题");
        assert!(!app.assistant.workspace.title_editing);

        // 空标题不保存。
        click_header_title(&mut ctx, &mut target, &mut app, "新标题");
        set_title_input(&mut ctx, &mut target, &mut app, "   ");
        press_key(&mut ctx, &mut target, &mut app, cpui::Key::Enter);
        assert_eq!(app.assistant.history[0].title, "新标题");
        assert!(!app.assistant.workspace.title_editing);

        // 保存失败：回滚旧标题并在提示行说明。
        app.db.execute_batch("PRAGMA query_only=ON").unwrap();
        click_header_title(&mut ctx, &mut target, &mut app, "新标题");
        set_title_input(&mut ctx, &mut target, &mut app, "写不进去");
        press_key(&mut ctx, &mut target, &mut app, cpui::Key::Enter);
        app.db.execute_batch("PRAGMA query_only=OFF").unwrap();
        assert_eq!(app.assistant.history[0].title, "新标题");
        assert_eq!(app.assistant.workspace.title_draft, "新标题");
        assert!(app.assistant.notice.contains("标题保存失败"), "{}", app.assistant.notice);
        ctx.frame(&mut target, &mut app);
        assert!(nodes_text(&ctx).contains("标题保存失败"), "提示应显示在界面上");
    }

    #[test]
    fn project_tree_folds_and_starts_new_chat_without_overwriting_other_project_draft() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let assistant = Assistant {
            history: vec![
                Chat {
                    title: "甲对话".into(),
                    session: Some(Session {
                        cwd: "/work/项目甲".into(),
                        provider: "pi".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                Chat {
                    title: "乙对话".into(),
                    session: Some(Session {
                        cwd: "/work/项目乙".into(),
                        provider: "pi".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
            active: Some(0),
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        let all_text = |ctx: &Context| -> String {
            ctx.accessibility()
                .nodes
                .into_iter()
                .filter_map(|(_, n)| {
                    n.value()
                        .or_else(|| n.label())
                        .map(str::to_string)
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        // 1. 折叠项目甲：隐藏其下对话行，项目乙对话仍可见；展开后恢复。
        click_button(&mut ctx, &mut target, &mut app, "收起项目 项目甲");
        let after_fold = all_text(&ctx);
        assert!(!after_fold.contains("甲对话") || app.assistant.workspace.folded.contains("/work/项目甲"));
        assert!(after_fold.contains("乙对话"));
        click_button(&mut ctx, &mut target, &mut app, "展开项目 项目甲");
        assert!(!app.assistant.workspace.folded.contains("/work/项目甲"));

        // 2. 在项目乙就地新建对话：新会话目录切到 /work/项目乙。
        click_button(&mut ctx, &mut target, &mut app, "在项目 /work/项目乙 新建对话");
        assert!(app.assistant.active.is_none());
        assert_eq!(app.assistant.session().cwd, "/work/项目乙");

        // 3. 在项目乙填写未发草稿后，点击项目甲就地新建：禁止覆盖草稿或误带入项目甲，且给出提示。
        app.assistant.new_chat.draft = "项目乙未发送草稿".into();
        ctx.frame(&mut target, &mut app);
        click_button(&mut ctx, &mut target, &mut app, "在项目 /work/项目甲 新建对话");
        assert_eq!(app.assistant.new_chat.draft, "项目乙未发送草稿");
        assert_eq!(app.assistant.session().cwd, "/work/项目乙");
        assert!(app.assistant.notice.contains("项目乙") && app.assistant.notice.contains("项目甲"));
    }

    #[test]
    fn sidebar_keeps_same_leaf_projects_separate_and_ignores_fold_while_searching() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let chat = |title: &str, cwd: &str| Chat {
            title: title.into(),
            session: Some(Session {
                cwd: cwd.into(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![
                chat("甲对话", "/work/一/共享"),
                chat("乙对话", "/work/二/共享"),
                chat("丙对话", "/work/一/共享"),
            ],
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        let all_text = |ctx: &Context| -> String {
            ctx.accessibility()
                .nodes
                .into_iter()
                .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let tree = ctx.accessibility();
        let labels = tree
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == Role::Label)
            .filter_map(|(_, n)| n.value().map(str::to_string))
            .collect::<Vec<_>>();
        // 同名末级目录不合并：两个项目都各自渲染，并显示完整路径区分。
        assert!(labels.iter().any(|v| v.as_str() == "/work/一/共享"));
        assert!(labels.iter().any(|v| v.as_str() == "/work/二/共享"));
        assert!(!labels.iter().any(|v| v.as_str() == "共享"));
        let buttons = tree
            .nodes
            .iter()
            .filter(|(_, n)| n.role() == Role::Button)
            .filter_map(|(_, n)| n.label().map(str::to_string))
            .collect::<Vec<_>>();
        assert!(buttons.iter().any(|b| b.as_str() == "在项目 /work/一/共享 新建对话"));
        assert!(buttons.iter().any(|b| b.as_str() == "在项目 /work/二/共享 新建对话"));
        assert_eq!(buttons.iter().filter(|b| b.as_str() == "收起项目 共享").count(), 2);

        // 折叠项目一后，该项目下的两条对话隐藏，项目二仍显示。
        app.assistant.workspace.folded.insert("/work/一/共享".into());
        ctx.frame(&mut target, &mut app);
        let folded = all_text(&ctx);
        assert!(!folded.contains("甲对话") && !folded.contains("丙对话"));
        assert!(folded.contains("乙对话"));

        // 搜索时临时忽略折叠，两个项目下匹配的对话都可见；清空搜索后恢复原折叠状态。
        app.assistant.filter = "对话".into();
        ctx.frame(&mut target, &mut app);
        let searched = all_text(&ctx);
        assert!(searched.contains("甲对话") && searched.contains("丙对话") && searched.contains("乙对话"));
        app.assistant.filter.clear();
        ctx.frame(&mut target, &mut app);
        let restored = all_text(&ctx);
        assert!(!restored.contains("甲对话") && !restored.contains("丙对话"));
        assert!(restored.contains("乙对话"));
    }

    #[test]
    fn project_root_uses_nearest_git_entry_and_keeps_same_leaf_folders_distinct() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("仓库");
        let nested = repo.join("src/深层");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        assert_eq!(
            project_root(&nested.to_string_lossy()),
            repo.to_string_lossy()
        );
        // 最近一层 .git 优先：内层 .git 文件（worktree/submodule）作为根目录。
        let worktree = repo.join("内部工作树");
        let worktree_sub = worktree.join("子目录");
        std::fs::create_dir_all(&worktree_sub).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: ../.git\n").unwrap();
        assert_eq!(
            project_root(&worktree_sub.to_string_lossy()),
            worktree.to_string_lossy()
        );

        // 没有 .git 时按完整路径区分，同名末级目录绝不合并。
        let left = tmp.path().join("一/同名");
        let right = tmp.path().join("二/同名");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        assert_eq!(project_root(&left.to_string_lossy()), left.to_string_lossy());
        assert_eq!(project_root(&right.to_string_lossy()), right.to_string_lossy());
        assert_ne!(
            project_root(&left.to_string_lossy()),
            project_root(&right.to_string_lossy())
        );
        assert_eq!(project_root(""), "");
        // 根目录 '/' 是有效目录，不能和空目录或「无项目」合并。
        assert_eq!(project_root("/"), "/");
        assert_ne!(project_root("/"), project_root(""));
    }

    #[test]
    fn row_actions_target_non_current_chat_and_keep_current_draft_and_index() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let chat = |title: &str, cwd: &str| Chat {
            title: title.into(),
            draft: format!("{title}草稿"),
            session: Some(Session {
                cwd: cwd.into(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![chat("甲对话", "/work/项目甲"), chat("乙对话", "/work/项目乙")],
            active: Some(1),
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }

        // 归档非当前行不改变当前会话与草稿，立即写库；恢复后回到原分组。
        hover_link(&mut ctx, &mut target, &mut app, "甲对话");
        click_button(&mut ctx, &mut target, &mut app, "归档 甲对话");
        assert!(app.assistant.history[0].archived);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].draft, "乙对话草稿");
        assert_eq!(
            store::get::<serde_json::Value>(&app.db, "aiChatSessions").unwrap()[0]["archived"],
            true
        );
        app.assistant.show_archived = true;
        ctx.frame(&mut target, &mut app);
        hover_link(&mut ctx, &mut target, &mut app, "甲对话");
        click_button(&mut ctx, &mut target, &mut app, "恢复 甲对话");
        assert!(!app.assistant.history[0].archived);
        assert_eq!(app.assistant.active, Some(1));
        app.assistant.show_archived = false;
        ctx.frame(&mut target, &mut app);

        // 删除非当前行只移除目标；当前索引随之前移，当前草稿保持。
        hover_link(&mut ctx, &mut target, &mut app, "甲对话");
        click_button(&mut ctx, &mut target, &mut app, "删除 甲对话");
        assert!(ctx.accessibility().nodes.iter().any(|(_, n)| n.role() == Role::Dialog));
        assert_eq!(app.assistant.history.len(), 2);
        click_button(&mut ctx, &mut target, &mut app, "确认删除");
        assert_eq!(app.assistant.history.len(), 1);
        assert_eq!(app.assistant.history[0].title, "乙对话");
        assert_eq!(app.assistant.history[0].draft, "乙对话草稿");
        assert_eq!(app.assistant.active, Some(0));
        assert_eq!(
            store::get::<serde_json::Value>(&app.db, "aiChatSessions")
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn selection_changes_keep_search_fold_archive_filter_cwd_and_drafts() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cwd_a = tmp.path().join("项目甲/子");
        let cwd_b = tmp.path().join("项目乙");
        let cwd_c = tmp.path().join("项目乙/子");
        let cwd_new = tmp.path().join("新项目");
        for dir in [&cwd_a, &cwd_b, &cwd_c] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let chat = |title: &str, cwd: &Path| Chat {
            title: title.into(),
            draft: format!("{title}草稿"),
            session: Some(Session {
                cwd: cwd.to_string_lossy().into_owned(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut assistant = Assistant {
            history: vec![
                chat("甲对话", &cwd_a),
                chat("乙对话", &cwd_b),
                chat("丙对话", &cwd_c),
            ],
            active: Some(2),
            filter: "对话".into(),
            ..Default::default()
        };
        assistant.workspace.folded.insert(cwd_a.to_string_lossy().into_owned());
        assistant.new_chat.session = Some(Session {
            cwd: cwd_new.to_string_lossy().into_owned(),
            provider: "pi".into(),
            ..Default::default()
        });
        assistant.new_chat.draft = "新草稿".into();
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);

        // 搜索条件下删除非当前行：当前会话前移，草稿、实际 cwd、搜索和折叠状态保留。
        hover_link(&mut ctx, &mut target, &mut app, "甲对话");
        click_button(&mut ctx, &mut target, &mut app, "删除 甲对话");
        click_button(&mut ctx, &mut target, &mut app, "确认删除");
        assert_eq!(app.assistant.history.len(), 2);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].title, "丙对话");
        assert_eq!(app.assistant.history[1].draft, "丙对话草稿");
        assert_eq!(app.assistant.session().cwd, cwd_c.to_string_lossy());
        assert_eq!(app.assistant.filter, "对话");
        assert!(app.assistant.workspace.folded.contains(cwd_a.to_string_lossy().as_ref()));
        assert!(!app.assistant.show_archived);

        // 归档/恢复非当前行不改变选中项、草稿、实际 cwd 与已归档筛选。
        hover_link(&mut ctx, &mut target, &mut app, "乙对话");
        click_button(&mut ctx, &mut target, &mut app, "归档 乙对话");
        assert!(app.assistant.history[0].archived);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].draft, "丙对话草稿");
        assert_eq!(app.assistant.session().cwd, cwd_c.to_string_lossy());
        app.assistant.show_archived = true;
        ctx.frame(&mut target, &mut app);
        hover_link(&mut ctx, &mut target, &mut app, "乙对话");
        click_button(&mut ctx, &mut target, &mut app, "恢复 乙对话");
        assert!(!app.assistant.history[0].archived);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].draft, "丙对话草稿");
        assert_eq!(app.assistant.filter, "对话");
        assert!(app.assistant.show_archived);

        // 已归档筛选下删除当前会话：回到新对话，新对话草稿和实际 cwd 保留。
        app.assistant.show_archived = false;
        app.assistant.filter = "丙".into();
        ctx.frame(&mut target, &mut app);
        hover_link(&mut ctx, &mut target, &mut app, "丙对话");
        click_button(&mut ctx, &mut target, &mut app, "删除 丙对话");
        click_button(&mut ctx, &mut target, &mut app, "确认删除");
        assert_eq!(app.assistant.history.len(), 1);
        assert_eq!(app.assistant.active, None);
        assert_eq!(app.assistant.new_chat.draft, "新草稿");
        assert_eq!(app.assistant.session().cwd, cwd_new.to_string_lossy());
        assert_eq!(app.assistant.filter, "丙");
        assert!(app.assistant.workspace.folded.contains(cwd_a.to_string_lossy().as_ref()));
        assert!(!app.assistant.show_archived);
        let text = ctx
            .accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("没有匹配的对话"), "{text}");
    }

    #[test]
    fn row_actions_roll_back_when_saving_fails() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let chat = |title: &str| Chat {
            title: title.into(),
            draft: format!("{title}草稿"),
            session: Some(Session {
                cwd: "/work/项目甲".into(),
                provider: "pi".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let assistant = Assistant {
            history: vec![chat("甲对话"), chat("乙对话")],
            active: Some(1),
            ..Default::default()
        };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(980.0, 900.0, 1.0).unwrap();
        let mut app = SidebarApp { assistant, db };
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        app.db.execute_batch("PRAGMA query_only=ON").unwrap();

        // 行尾归档/删除图标只在悬停时出现。
        hover_link(&mut ctx, &mut target, &mut app, "乙对话");
        click_button(&mut ctx, &mut target, &mut app, "归档 乙对话");
        assert!(!app.assistant.history[1].archived);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].draft, "乙对话草稿");

        click_button(&mut ctx, &mut target, &mut app, "删除 乙对话");
        click_button(&mut ctx, &mut target, &mut app, "确认删除");
        assert_eq!(app.assistant.history.len(), 2);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].title, "乙对话");
        assert_eq!(app.assistant.history[1].draft, "乙对话草稿");
        assert_eq!(
            store::get::<serde_json::Value>(&app.db, "aiChatSessions").unwrap(),
            serde_json::Value::Null
        );
        app.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    }
}

#[cfg(test)]
mod find_and_step_tests {
    use super::*;
    use crate::ai::{Change, Session, git};
    use crate::store;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{App, Context, Offscreen, Shortcut, Theme};
    use rusqlite::Connection;

    struct FindApp {
        assistant: Assistant,
        db: Connection,
    }

    impl FindApp {
        fn new(assistant: Assistant, db: Connection, width: f32, theme: Theme) -> (Self, Context, Offscreen) {
            let ctx = Context::new(Theme { motion: 0., ..theme });
            let target = Offscreen::new(width, 900., 1.).unwrap();
            let app = Self { assistant, db };
            (app, ctx, target)
        }
    }

    impl cpui::App for FindApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let assistant = &mut self.assistant;
            let db = &self.db;
            ui.column().w_fill().h_fill().children(|ui| {
                assistant.ui(ui, db);
            });
        }
    }

    /// 按可见文案点控件：按钮走无障碍动作，输入框走真实指针点击（后者不支持无障碍 Click）。
    fn click(ctx: &mut Context, target: &mut Offscreen, app: &mut FindApp, label: &str) {
        let (id, role, bounds) = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(id, n)| {
                (n.label() == Some(label) || n.value() == Some(label))
                    .then(|| (id, n.role(), n.bounds()))
            })
            .unwrap_or_else(|| panic!("找不到控件 {label:?}"));
        if role == Role::Button {
            assert!(ctx.accessibility_action(ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            }));
            ctx.frame(target, app);
            ctx.frame(target, app);
            return;
        }
        let rect = bounds.unwrap_or_else(|| panic!("控件 {label:?} 没有边界"));
        let point = (((rect.x0 + rect.x1) / 2.) as f32, ((rect.y0 + rect.y1) / 2.) as f32);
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

    fn labels(ctx: &Context) -> Vec<String> {
        ctx.accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, n)| n.value().map(str::to_owned).or_else(|| n.label().map(str::to_owned)))
            .collect()
    }

    fn bounds_of(ctx: &Context, label: &str) -> Option<cpui::accesskit::Rect> {
        ctx.accessibility()
            .nodes
            .into_iter()
            .find_map(|(_, n)| {
                (n.label() == Some(label) || n.value() == Some(label))
                    .then(|| n.bounds())
                    .flatten()
            })
    }

    fn chat_with(turns: Vec<super::super::Turn>, cwd: &str) -> Chat {
        Chat {
            title: "查找会话".into(),
            turns,
            session: Some(Session { cwd: cwd.into(), provider: "pi".into(), ..Default::default() }),
            ..Default::default()
        }
    }

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        db
    }

    fn save_png(target: &Offscreen, path: &std::path::Path) {
        let snap = target.snapshot();
        let rgba: Vec<_> = snap
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        std::fs::write(path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
    }

    #[test]
    fn cycle_hit_wraps_in_both_directions_and_ignores_empty_hits() {
        assert_eq!(cycle_hit(0, 3, true), 1);
        assert_eq!(cycle_hit(2, 3, true), 0, "到尾回到首条");
        assert_eq!(cycle_hit(0, 3, false), 2, "到头回到末条");
        assert_eq!(cycle_hit(1, 0, true), 0, "没有命中时停在 0");
    }

    #[test]
    fn message_find_bar_counts_cycles_and_closes_on_escape_only() {
        // 三处命中在首轮（提问 1 + 回答 2），末轮提问 1 处，共 4 处；第二轮无命中。
        let turns = vec![
            super::super::Turn {
                question: "第一个问题：关键字".into(),
                answer: "回答里也有 关键字，还有 关键字。".into(),
                ..Default::default()
            },
            super::super::Turn { question: "第二个问题".into(), answer: "没有命中".into(), ..Default::default() },
            super::super::Turn { question: "第三个问题：关键字".into(), answer: "回答".into(), ..Default::default() },
        ];
        let assistant = Assistant {
            history: vec![chat_with(turns, "/tmp")],
            active: Some(0),
            ..Default::default()
        };
        let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., Theme::light());
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(!app.assistant.workspace.find_open(), "默认不显示查找条");

        ctx.input.push_shortcut(Shortcut::command('f'));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.assistant.workspace.find_open(), "⌘F 应打开会话内查找条\n{:?}", labels(&ctx));

        click(&mut ctx, &mut target, &mut app, "会话内查找");
        ctx.input.text.push_str("关键字");
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(labels(&ctx).iter().any(|label| label == "1/4"), "应显示首个命中与总数\n{:?}", labels(&ctx));
        assert_eq!(
            app.assistant.history[0].view.active_turn,
            Some(0),
            "大纲轨道高亮当前命中所在的轮次"
        );

        click(&mut ctx, &mut target, &mut app, "下一个命中");
        click(&mut ctx, &mut target, &mut app, "下一个命中");
        assert!(labels(&ctx).iter().any(|label| label == "3/4"), "两个下一处应到 3/4\n{:?}", labels(&ctx));
        for _ in 0..3 {
            click(&mut ctx, &mut target, &mut app, "上一个命中");
        }
        assert!(labels(&ctx).iter().any(|label| label == "4/4"), "首命中再上一个应循环到末命中\n{:?}", labels(&ctx));
        assert_eq!(app.assistant.history[0].view.active_turn, Some(2), "末个命中在第三轮");

        // 查找条在输入区之前渲染并先取走 Esc：同一帧里输入区收不到 Esc，不会触发停止。
        ctx.input.push_key(cpui::Key::Escape);
        ctx.frame(&mut target, &mut app);
        assert!(!app.assistant.workspace.find_open(), "Esc 应关闭查找条");
        ctx.frame(&mut target, &mut app);
        assert!(!app.assistant.workspace.find_open(), "关闭后保持关闭");
    }

    #[test]
    fn message_find_tracks_streamed_retried_and_appended_turns() {
        let turns = vec![super::super::Turn { question: "第一轮问题".into(), ..Default::default() }];
        let assistant = Assistant {
            history: vec![chat_with(turns, "/tmp")],
            active: Some(0),
            ..Default::default()
        };
        let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., Theme::light());
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        ctx.input.push_shortcut(Shortcut::command('f'));
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "会话内查找");
        ctx.input.text.push_str("needle");
        let refresh = |ctx: &mut Context, target: &mut Offscreen, app: &mut FindApp, expected: &str| {
            for _ in 0..2 {
                ctx.frame(target, app);
            }
            assert!(
                labels(ctx).iter().any(|label| label == expected),
                "应显示 {expected}\n{:?}",
                labels(ctx)
            );
        };
        refresh(&mut ctx, &mut target, &mut app, "无结果");
        assert_eq!(app.assistant.history[0].view.active_turn, None);

        let feed = |app: &mut FindApp, kind: &str, text: &str| {
            let turns = &mut app.assistant.history[0].turns;
            let last = turns.len() - 1;
            turns[last].consume(Ok(crate::ai::runtime::Event { kind: kind.into(), text: text.into() }));
        };
        // 流式追加两处命中：末轮回答变化后计数和大纲高亮都要跟上。
        feed(&mut app, "delta", "needle");
        refresh(&mut ctx, &mut target, &mut app, "1/1");
        assert_eq!(app.assistant.history[0].view.active_turn, Some(0));
        feed(&mut app, "delta", " needle");
        refresh(&mut ctx, &mut target, &mut app, "1/2");

        // 切到第二条后再追加第三处，当前命中仍留在第二条。
        click(&mut ctx, &mut target, &mut app, "下一个命中");
        assert!(labels(&ctx).iter().any(|label| label == "2/2"), "{:?}", labels(&ctx));
        feed(&mut app, "delta", " needle");
        refresh(&mut ctx, &mut target, &mut app, "2/3");
        assert_eq!(app.assistant.history[0].view.active_turn, Some(0));

        // 同一帧内 retry 后换成等长但无命中的正文，不能沿用旧命中。
        feed(&mut app, "retry", "自动重试");
        feed(&mut app, "delta", &"x".repeat("needle needle needle".len()));
        refresh(&mut ctx, &mut target, &mut app, "无结果");
        assert_eq!(app.assistant.history[0].view.active_turn, None);

        // 恢复命中并切到第二条后追加一轮，命中不应跳回第一条。
        feed(&mut app, "retry", "自动重试");
        feed(&mut app, "delta", "needle needle");
        refresh(&mut ctx, &mut target, &mut app, "1/2");
        click(&mut ctx, &mut target, &mut app, "下一个命中");
        assert!(labels(&ctx).iter().any(|label| label == "2/2"), "{:?}", labels(&ctx));
        app.assistant.history[0].turns.push(super::super::Turn {
            question: "第二轮问题".into(),
            answer: "补充 needle".into(),
            ..Default::default()
        });
        refresh(&mut ctx, &mut target, &mut app, "2/3");
        assert_eq!(app.assistant.history[0].view.active_turn, Some(0));

        // 继续给第二轮追加命中：前面的命中沿用，当前第二条保持不动。
        feed(&mut app, "delta", " needle");
        refresh(&mut ctx, &mut target, &mut app, "2/4");
        assert_eq!(app.assistant.history[0].view.active_turn, Some(0));
        click(&mut ctx, &mut target, &mut app, "下一个命中");
        assert!(labels(&ctx).iter().any(|label| label == "3/4"), "{:?}", labels(&ctx));
        assert_eq!(app.assistant.history[0].view.active_turn, Some(1));

        // 第二轮 retry 清空后命中收缩，当前序号夹紧回第一轮第二条。
        feed(&mut app, "retry", "自动重试");
        refresh(&mut ctx, &mut target, &mut app, "2/2");
        assert_eq!(app.assistant.history[0].view.active_turn, Some(0));
    }

    #[test]
    fn message_find_reveals_streaming_code_after_retry_and_fence_close() {
        for mode in ["retry", "oneframe", "pending"] {
            let turns = vec![
                super::super::Turn { question: "第一轮".into(), answer: "普通回答".into(), ..Default::default() },
                super::super::Turn { question: "第二轮".into(), answer: "普通回答".into(), ..Default::default() },
                super::super::Turn { question: "流式测试".into(), ..Default::default() },
            ];
            let assistant = Assistant {
                history: vec![chat_with(turns, "/tmp")],
                active: Some(0),
                ..Default::default()
            };
            let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., Theme::light());
            let frames = |ctx: &mut Context, target: &mut Offscreen, app: &mut FindApp| {
                for _ in 0..4 {
                    ctx.frame(target, app);
                }
            };
            let feed = |app: &mut FindApp, kind: &str, text: &str| {
                let turns = &mut app.assistant.history[0].turns;
                let last = turns.len() - 1;
                turns[last].consume(Ok(crate::ai::runtime::Event { kind: kind.into(), text: text.into() }));
            };
            let assert_hit = |ctx: &Context| {
                let top = bounds_of(ctx, "跳到第 1 轮：第一轮").expect("首轮刻度应存在").y0;
                let bottom = bounds_of(ctx, "跳到第 3 轮：流式测试").expect("末轮刻度应存在").y1;
                let rect = bounds_of(ctx, "needle_250").expect("第 250 行命中代码应渲染");
                assert!(
                    rect.y1 > rect.y0 && rect.y0 >= top && rect.y1 <= bottom,
                    "第 250 行代码应在消息区内：{rect:?}，消息区 {top}..{bottom}"
                );
            };
            frames(&mut ctx, &mut target, &mut app);
            ctx.input.push_shortcut(Shortcut::command('f'));
            frames(&mut ctx, &mut target, &mut app);
            click(&mut ctx, &mut target, &mut app, "会话内查找");
            ctx.input.text.push_str("needle");
            frames(&mut ctx, &mut target, &mut app);
            assert!(labels(&ctx).iter().any(|label| label == "无结果"), "{mode}\n{:?}", labels(&ctx));
            if mode == "retry" || mode == "oneframe" {
                // 先命中一次，再 retry；oneframe 模式把 retry 和新代码块压在同一帧（模拟每帧 256 事件上限）。
                feed(&mut app, "delta", "needle\n");
                frames(&mut ctx, &mut target, &mut app);
                feed(&mut app, "retry", "自动重试");
                if mode == "retry" {
                    frames(&mut ctx, &mut target, &mut app);
                    assert!(labels(&ctx).iter().any(|label| label == "无结果"), "{mode}\n{:?}", labels(&ctx));
                }
            }
            // 250 行代码块：第 250 行命中在第二页；pending 模式先收到未闭合围栏，共 350 行。
            feed(
                &mut app,
                "delta",
                &format!(
                    "```rust\n{}needle_250\n{}",
                    "line\n".repeat(249),
                    if mode == "pending" { "tail\n".repeat(100) } else { "```\n".to_owned() }
                ),
            );
            frames(&mut ctx, &mut target, &mut app);
            assert!(labels(&ctx).iter().any(|label| label == "1/1"), "{mode}\n{:?}", labels(&ctx));
            assert!(!labels(&ctx).iter().any(|label| label.contains("已折叠")), "{mode} 命中代码不应折叠\n{:?}", labels(&ctx));
            if mode == "pending" {
                assert!(!labels(&ctx).iter().any(|label| label.ends_with(" 页")), "{mode} 未闭合不分页\n{:?}", labels(&ctx));
                assert_hit(&ctx);
                feed(&mut app, "delta", "```\n回答结束");
                frames(&mut ctx, &mut target, &mut app);
                assert!(labels(&ctx).iter().any(|label| label == "1/1"), "{mode}\n{:?}", labels(&ctx));
            }
            assert!(labels(&ctx).iter().any(|label| label == "第 2/2 页"), "{mode} 闭合后应停在命中页\n{:?}", labels(&ctx));
            assert!(!labels(&ctx).iter().any(|label| label.contains("已折叠")), "{mode} 闭合后仍不应折叠\n{:?}", labels(&ctx));
            assert_hit(&ctx);
        }
    }

    #[test]
    fn find_bar_highlights_and_scrolls_to_turn_257_and_1000_when_only_the_last_turn_matches() {
        for turns_count in [257usize, 1000] {
            let turns: Vec<super::super::Turn> = (0..turns_count)
                .map(|i| super::super::Turn {
                    question: format!("第 {} 轮问题", i + 1),
                    answer: if i + 1 == turns_count { "只有最后一轮包含 needle".into() } else { "普通回答".into() },
                    ..Default::default()
                })
                .collect();
            let assistant = Assistant {
                history: vec![chat_with(turns, "/tmp")],
                active: Some(0),
                ..Default::default()
            };
            let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., Theme::light());
            for _ in 0..2 {
                ctx.frame(&mut target, &mut app);
            }
            // 先上翻离开底部，证明随后是查找把视窗带到末轮。
            ctx.input.pointer = Some((500., 300.));
            // 1000 轮的内容高度约 18 万像素，滚动量要足够回到首轮。
            ctx.input.scroll = -1_000_000.;
            ctx.frame(&mut target, &mut app);
            ctx.input.scroll = 0.;
            ctx.frame(&mut target, &mut app);
            ctx.input.pointer = None;
            ctx.frame(&mut target, &mut app);
            let first_before = bounds_of(&ctx, "收起第 1 轮消息").expect("第 1 轮标题应存在");
            assert!(first_before.y0 >= 0.0 && first_before.y1 <= 900.0, "上翻后应看到第 1 轮：{first_before:?}");
            let last_title = format!("收起第 {turns_count} 轮消息");
            let last_before = bounds_of(&ctx, &last_title).expect("末轮标题应存在");
            assert!(last_before.y0 >= 900.0, "上翻后末轮应在视口下方：{last_before:?}");

            ctx.input.push_shortcut(Shortcut::command('f'));
            for _ in 0..2 {
                ctx.frame(&mut target, &mut app);
            }
            click(&mut ctx, &mut target, &mut app, "会话内查找");
            ctx.input.text.push_str("needle");
            for _ in 0..3 {
                ctx.frame(&mut target, &mut app);
            }
            assert!(labels(&ctx).iter().any(|label| label == "1/1"), "命中总数应按真实扫描计为 1/1\n{:?}", labels(&ctx));
            let last = bounds_of(&ctx, &last_title).expect("末轮标题应存在");
            assert!(
                last.y0 >= 0.0 && last.y1 <= 900.0,
                "查找应把末轮滚进视口：{last:?}"
            );
            assert_eq!(
                app.assistant.history[0].view.active_turn,
                Some(turns_count - 1),
                "大纲高亮取的命中轮次应是末轮，而不是 u8 截断后的 0"
            );
            // 轨道与消息区同高：首刻度上沿和末刻度下沿就是消息区的上下界。
            let rail_first = bounds_of(&ctx, "跳到第 1 轮：第 1 轮问题").expect("首轮刻度应存在");
            let rail_last = bounds_of(&ctx, &format!("跳到第 {turns_count} 轮：第 {turns_count} 轮问题"))
                .expect("末轮刻度应存在");
            assert!(
                rail_last.y1.min(900.) - rail_last.y0.max(0.) > 0.,
                "末轮刻度应在窗内可见：{rail_last:?}"
            );
            let body = ctx
                .accessibility()
                .nodes
                .into_iter()
                .find_map(|(_, node)| {
                    node.value()
                        .or_else(|| node.label())
                        .is_some_and(|text| text.contains("只有最后一轮包含 needle"))
                        .then(|| node.bounds())
                        .flatten()
                })
                .expect("末轮命中正文应存在");
            assert!(
                body.y1 > body.y0 && body.y0 >= rail_first.y0 && body.y1 <= rail_last.y1,
                "末轮命中正文应落在消息区内：正文 {body:?}，消息区 {:?}..{:?}",
                rail_first.y0,
                rail_last.y1
            );
        }
    }

    #[test]
    fn message_find_expands_collapsed_turn_code_and_pages_to_hits() {
        // 210 行代码：第 200 行在第 1 页，第 201 行在第 2 页，各自只有一处 needle 命中。
        let code: String = (1..=210)
            .map(|n| match n {
                200 => "needle_200\n".to_owned(),
                201 => "needle_201\n".to_owned(),
                _ => format!("let line_{n} = {n};\n"),
            })
            .collect();
        let turns = vec![
            super::super::Turn {
                question: "代码轮".into(),
                answer: format!("长代码：\n\n```text\n{code}```\n"),
                ..Default::default()
            },
            super::super::Turn { question: "第二轮".into(), answer: "普通回答".into(), ..Default::default() },
            super::super::Turn { question: "第三轮".into(), answer: "普通回答".into(), ..Default::default() },
        ];
        let assistant = Assistant {
            history: vec![chat_with(turns, "/tmp")],
            active: Some(0),
            ..Default::default()
        };
        let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., Theme::light());
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "全部收起");
        assert!(labels(&ctx).iter().any(|label| label == "展开第 1 轮消息"), "{:?}", labels(&ctx));
        // 轨道与消息区同高；查找条与翻页会改变消息区高度，每次断言前重新取首末刻度。
        let assert_visible = |ctx: &Context, text: &str| {
            let top = bounds_of(ctx, "跳到第 1 轮：代码轮").expect("首轮刻度应存在").y0;
            let bottom = bounds_of(ctx, "跳到第 3 轮：第三轮").expect("末轮刻度应存在").y1;
            let rect = bounds_of(ctx, text)
                .unwrap_or_else(|| panic!("{text} 应渲染在页内：{:?}", labels(ctx)));
            assert!(
                rect.y1 > rect.y0 && rect.y0 >= top && rect.y1 <= bottom,
                "{text} 的代码行应在消息区内：{rect:?}，消息区 {top}..{bottom}"
            );
        };

        ctx.input.push_shortcut(Shortcut::command('f'));
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        click(&mut ctx, &mut target, &mut app, "会话内查找");
        ctx.input.text.push_str("needle");
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(labels(&ctx).iter().any(|label| label == "1/2"), "{:?}", labels(&ctx));
        assert!(labels(&ctx).iter().any(|label| label == "收起第 1 轮消息"), "命中应展开折叠轮次\n{:?}", labels(&ctx));
        assert!(labels(&ctx).iter().any(|label| label == "第 1/2 页"), "第 200 行应落在第 1 页\n{:?}", labels(&ctx));
        assert_visible(&ctx, "needle_200");

        click(&mut ctx, &mut target, &mut app, "下一个命中");
        ctx.frame(&mut target, &mut app);
        assert!(labels(&ctx).iter().any(|label| label == "2/2"), "{:?}", labels(&ctx));
        assert!(labels(&ctx).iter().any(|label| label == "第 2/2 页"), "第 201 行应翻到第 2 页\n{:?}", labels(&ctx));
        assert_visible(&ctx, "needle_201");

        click(&mut ctx, &mut target, &mut app, "上一个命中");
        ctx.frame(&mut target, &mut app);
        assert!(labels(&ctx).iter().any(|label| label == "1/2"), "{:?}", labels(&ctx));
        assert!(labels(&ctx).iter().any(|label| label == "第 1/2 页"), "回到上一命中应翻回第 1 页\n{:?}", labels(&ctx));
        assert_visible(&ctx, "needle_200");
    }

    #[test]
    fn message_find_bar_shows_counts_for_each_theme() {
        let shots = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase12");
        std::fs::create_dir_all(&shots).unwrap();
        for (name, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
            let turns = vec![
                super::super::Turn {
                    question: "整理定价面板的关键结论".into(),
                    answer: "结论一：缓存命中率提升。\n结论二：定价面板保持只读。".into(),
                    ..Default::default()
                },
                super::super::Turn {
                    question: "定价面板还要补什么？".into(),
                    answer: "补上定价面板的逐块差异。".into(),
                    ..Default::default()
                },
            ];
            let assistant = Assistant {
                history: vec![chat_with(turns, "/tmp")],
                active: Some(0),
                ..Default::default()
            };
            let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., theme);
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            ctx.input.push_shortcut(Shortcut::command('f'));
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            click(&mut ctx, &mut target, &mut app, "会话内查找");
            ctx.input.text.push_str("定价面板");
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            assert!(labels(&ctx).iter().any(|label| label == "1/4"), "{name}: 命中计数\n{:?}", labels(&ctx));
            save_png(&target, &shots.join(format!("find-bar-{name}.png")));
        }
    }

    fn hunk_demo_repo() -> (git::RepoStatus, Vec<(git::FileKey, Vec<Change>)>) {
        let status = git::RepoStatus {
            branch: "feature/hunk-step".into(),
            upstream: None,
            staged: vec![git::File { status: 'M', path: "src/ai/git.rs".into(), old_path: None }],
            unstaged: vec![],
            untracked: vec![],
        };
        let key = git::FileKey { group: git::Group::Staged, path: "src/ai/git.rs".into() };
        let diffs = vec![(
            key,
            vec![
                Change {
                    path: "src/ai/git.rs".into(),
                    start: 12,
                    before: "let old = 1;".into(),
                    after: "let new = 1;".into(),
                    truncated: false,
                },
                Change {
                    path: "src/ai/git.rs".into(),
                    start: 48,
                    before: "旧的第二块".into(),
                    after: "新的第二块".into(),
                    truncated: false,
                },
            ],
        )];
        (status, diffs)
    }

    #[test]
    fn git_panel_steps_hunks_and_resets_when_file_changes() {
        let shots = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase12");
        std::fs::create_dir_all(&shots).unwrap();
        for (name, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
            let (status, diffs) = hunk_demo_repo();
            let assistant = Assistant {
                history: vec![chat_with(vec![], "/tmp/hunk-step")],
                active: Some(0),
                ..Default::default()
            };
            let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 842., theme);
            app.assistant.git.inject_for_test("/tmp/hunk-step", status, diffs);
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            click(&mut ctx, &mut target, &mut app, "仓库改动");
            click(&mut ctx, &mut target, &mut app, "src/ai/git.rs");
            assert!(
                labels(&ctx).iter().any(|label| label == "第 1/2 块 · 第 12 行"),
                "{name}: 展开后应停在首块\n{:?}",
                labels(&ctx)
            );
            click(&mut ctx, &mut target, &mut app, "下一块");
            assert!(
                labels(&ctx).iter().any(|label| label == "第 2/2 块 · 第 48 行"),
                "{name}: 下一块应到第 2 块\n{:?}",
                labels(&ctx)
            );
            save_png(&target, &shots.join(format!("git-hunks-{name}.png")));

            // 键盘步进：指针停在面板内才生效（避免抢输入）。
            let inside = ctx
                .accessibility()
                .nodes
                .into_iter()
                .find_map(|(_, n)| (n.value() == Some("第 2/2 块 · 第 48 行")).then(|| n.bounds()).flatten())
                .unwrap_or_else(|| panic!("{name}: 缺少块序号"));
            let point = (((inside.x0 + inside.x1) / 2.) as f32, ((inside.y0 + inside.y1) / 2.) as f32);
            ctx.input.pointer = Some(point);
            ctx.frame(&mut target, &mut app);
            ctx.input.push_shortcut(Shortcut::new('p'));
            ctx.frame(&mut target, &mut app);
            assert!(
                labels(&ctx).iter().any(|label| label == "第 1/2 块 · 第 12 行"),
                "{name}: 悬停面板时按 p 应回到上一块\n{:?}",
                labels(&ctx)
            );
            ctx.input.pointer = None;
            ctx.frame(&mut target, &mut app);
            ctx.input.push_shortcut(Shortcut::new('n'));
            ctx.frame(&mut target, &mut app);
            assert!(
                labels(&ctx).iter().any(|label| label == "第 1/2 块 · 第 12 行"),
                "{name}: 指针不在面板内时 n 不应步进\n{:?}",
                labels(&ctx)
            );
            click(&mut ctx, &mut target, &mut app, "下一块");
            assert!(
                labels(&ctx).iter().any(|label| label == "第 2/2 块 · 第 48 行"),
                "{name}: 末块再下一块停在末块\n{:?}",
                labels(&ctx)
            );
            click(&mut ctx, &mut target, &mut app, "上一块");
            click(&mut ctx, &mut target, &mut app, "上一块");
            assert!(
                labels(&ctx).iter().any(|label| label == "第 1/2 块 · 第 12 行"),
                "{name}: 首块再上一块停在首块\n{:?}",
                labels(&ctx)
            );
            // 收起再展开同一个文件：块序号从首块重新开始。
            click(&mut ctx, &mut target, &mut app, "下一块");
            click(&mut ctx, &mut target, &mut app, "src/ai/git.rs");
            assert!(!app.assistant.git.is_expanded(&git::FileKey {
                group: git::Group::Staged,
                path: "src/ai/git.rs".into(),
            }));
        }
    }

    fn git_step_panel(tall: bool) -> (FindApp, Context, Offscreen) {
        let (mut status, mut diffs) = hunk_demo_repo();
        let b = git::File { path: "b.rs".into(), status: 'M', old_path: None };
        let mut rows = diffs[0].1.clone();
        for row in &mut rows {
            row.start += 100;
            row.path = b.path.clone();
            row.after = format!("target{}", row.start);
        }
        if tall {
            diffs[0].1[0].before.clear();
            diffs[0].1[0].after = format!("长块首行\n{}", "tail\n".repeat(40));
        }
        diffs.push((b.key(git::Group::Unstaged), rows));
        status.unstaged.push(b);
        let huge = git::File { path: "huge.rs".into(), status: 'M', old_path: None };
        diffs.push((
            huge.key(git::Group::Unstaged),
            vec![Change { path: huge.path.clone(), start: 1, before: String::new(), after: String::new(), truncated: true }],
        ));
        status.unstaged.push(huge);
        let assistant = Assistant {
            history: vec![chat_with(vec![], "/tmp/git-step")],
            active: Some(0),
            ..Default::default()
        };
        let (mut app, mut ctx, mut target) = FindApp::new(assistant, memory_db(), 1024., Theme::light());
        app.assistant.git.inject_for_test("/tmp/git-step", status, diffs);
        for _ in 0..2 { ctx.frame(&mut target, &mut app); }
        click(&mut ctx, &mut target, &mut app, "仓库改动");
        (app, ctx, target)
    }

    fn press_hunk(app: &mut FindApp, ctx: &mut Context, target: &mut Offscreen, key: char) {
        let r = bounds_of(ctx, "改动").unwrap();
        ctx.input.pointer = Some(((r.x0 + 6.) as f32, (r.y0 + 6.) as f32));
        ctx.frame(target, app);
        ctx.input.push_shortcut(Shortcut::new(key));
        for _ in 0..3 { ctx.frame(target, app); }
    }

    fn has_label(ctx: &Context, label: &str) -> bool {
        labels(ctx).iter().any(|s| s == label)
    }

    fn assert_in_view(ctx: &Context, label: &str) {
        let r = bounds_of(ctx, label).unwrap_or_else(|| panic!("缺少 {label}"));
        assert!(r.y0 >= 60. && r.y1 <= 650., "{label} 应在可视区：{r:?}");
    }

    #[test]
    fn git_panel_file_buttons_bind_their_own_file() {
        let (mut app, mut ctx, mut target) = git_step_panel(false);
        for label in ["src/ai/git.rs", "b.rs", "huge.rs", "下一块"] {
            click(&mut ctx, &mut target, &mut app, label);
        }
        assert!(has_label(&ctx, "第 2/2 块 · 第 48 行"));
        assert!(has_label(&ctx, "第 1/2 块 · 第 112 行"));
        assert!(has_label(&ctx, "已达到差异读取上限"));
        assert!(!has_label(&ctx, "第 1/1 块 · 第 1 行"));
    }

    #[test]
    fn git_panel_keyboard_crosses_files_and_clamps() {
        let (mut app, mut ctx, mut target) = git_step_panel(false);
        for label in ["src/ai/git.rs", "下一块"] {
            click(&mut ctx, &mut target, &mut app, label);
        }
        for (key, expected) in [
            ('n', "第 1/2 块 · 第 112 行"),
            ('n', "第 2/2 块 · 第 148 行"),
            ('n', "第 2/2 块 · 第 148 行"),
            ('p', "第 1/2 块 · 第 112 行"),
            ('p', "第 2/2 块 · 第 48 行"),
        ] {
            press_hunk(&mut app, &mut ctx, &mut target, key);
            assert!(has_label(&ctx, expected), "{key} 后应停在 {expected}：{:?}", labels(&ctx));
        }
    }

    #[test]
    fn git_panel_scrolls_long_block_first_line_into_view() {
        let (mut app, mut ctx, mut target) = git_step_panel(true);
        click(&mut ctx, &mut target, &mut app, "src/ai/git.rs");
        let tabs = bounds_of(&ctx, "改动").unwrap();
        click(&mut ctx, &mut target, &mut app, "下一块");
        for _ in 0..3 { ctx.frame(&mut target, &mut app); }
        assert_in_view(&ctx, "新的第二块");
        assert!((bounds_of(&ctx, "改动").unwrap().y0 - tabs.y0).abs() < 0.5, "顶部切换栏不应滚走");
        press_hunk(&mut app, &mut ctx, &mut target, 'p');
        assert_in_view(&ctx, "长块首行");
    }

    struct BandApp {
        assistant: Assistant,
        db: Connection,
        width: f32,
    }
    impl App for BandApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let (assistant, db, width) = (&mut self.assistant, &self.db, self.width);
            ui.column().w(width).h_fill().p(16).gap(12).children(|ui| assistant.ui(ui, db));
        }
    }

    /// 窄窗阅读带按父容器收缩不越界；宽窗保留把手，拖左 40px 宽度减 80px。
    #[test]
    fn narrow_band_fits_without_handles_and_wide_band_drags_reading_width() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut app = BandApp { assistant: Assistant::load(&db).unwrap(), db, width: 480. };
        let handle = |ctx: &Context, label: &str| {
            ctx.accessibility()
                .nodes
                .into_iter()
                .find_map(|(_, n)| (n.label() == Some(label)).then(|| n.bounds()).flatten())
        };
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(480., 900., 1.).unwrap();
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        assert!(handle(&ctx, "拖动调整阅读宽度（右侧）").is_none(), "窄窗放不下时不应显示把手");
        let over: Vec<(String, cpui::accesskit::Rect)> = ctx
            .accessibility()
            .nodes
            .into_iter()
            .filter_map(|(_, n)| {
                let rect = n.bounds()?;
                let label = n.label().or_else(|| n.value()).unwrap_or_default().to_owned();
                (rect.x1 > 480.5).then_some((label, rect))
            })
            .collect();
        assert!(over.is_empty(), "窄窗 480 下控件越界：{over:?}");

        app.width = 1200.;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(1200., 900., 1.).unwrap();
        for _ in 0..2 {
            ctx.frame(&mut target, &mut app);
        }
        let rect = handle(&ctx, "拖动调整阅读宽度（右侧）").expect("宽窗应显示阅读宽度把手");
        let start = ((rect.x0 + rect.x1) / 2.) as f32;
        let y = ((rect.y0 + rect.y1) / 2.) as f32;
        let before = app.assistant.reading_width();
        assert!((before - crate::desktop::CHAT_WIDTH_DEFAULT).abs() < 0.5);
        ctx.input.pointer = Some((start, y));
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.pressed = false;
        ctx.input.pointer = Some((start - 40., y));
        ctx.frame(&mut target, &mut app);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut app);
        ctx.input.released = false;
        ctx.input.pointer = None;
        ctx.frame(&mut target, &mut app);
        let after = app.assistant.reading_width();
        assert!((after - (before - 80.)).abs() < 1.0, "拖左 40px 应减 80px：{before} -> {after}");
        assert_eq!(app.assistant.take_reading_width_change(), Some(after));
    }
}
