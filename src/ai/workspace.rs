//! 侧栏和消息区分别滚动；标题和输入面板不进入滚动容器。
use super::files::{self, DirState, Entry};
use super::git::{self, DiffState, Group, StatusState};
use super::import::DIALOG;
use super::{Assistant, Chat, agent_icon};
use cpui::{Align, Color, IconName as Icon, Theme, Ui};
use rusqlite::Connection;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

#[derive(Default)]
pub(super) struct Workspace {
    collapsed: bool,
    history_open: bool,
    folded: HashSet<String>,
    more: bool,
    title_draft: String,
    pub(super) options: bool,
    // 删除会使 Vec 的索引复用，不能让旧编辑器的撤销历史跟到下一个会话。
    pub(super) generation: usize,
    // 同一实际目录的 Git 根只查一次，避免界面每帧访问文件系统；改动 cwd 会产生新键。
    roots: HashMap<String, String>,
}

impl Workspace {
    pub(super) fn switch(&mut self) {
        self.history_open = false;
        self.more = false;
        self.options = false;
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

impl Assistant {
    /// 宿主传入剩余的整块区域。窄屏历史和对话互斥，宽屏收起侧栏后释放全部宽度。
    /// 返回是否请求宿主打开现有的 AI 设置页。
    pub fn ui(&mut self, ui: &mut Ui<'_>, db: &Connection) -> bool {
        self.files.pump();
        self.git.pump();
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
                });
            });
        });
        self.import_ui(ui, db);
        open_settings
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
        let busy = self.busy();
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
                                    .text_sm()
                                    .font_semibold()
                                    .tooltip(full);
                                ui.text(items.len().to_string()).text_sm().muted();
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
                                    ui.key(i, |ui| {
                                        ui.row().w_fill().items_center().gap(2).children(|ui| {
                                            let dot = self.run.as_ref().filter(|r| r.owner == i).map(|run| {
                                                if run.approval.is_some() { t.warning } else { t.accent }
                                            });
                                            if let Some(color) = dot {
                                                ui.column()
                                                    .w(6)
                                                    .h(6)
                                                    .rounded_full()
                                                    .bg(color)
                                                    .children(|_| {});
                                            }
                                            // 导航项会按实际剩余宽度省略长标题，悬停仍能看到全名。
                                            // 选中行沿用主导航的强调色底，与用户主题联动。
                                            let mut row_theme = t;
                                            if self.active == Some(i) {
                                                row_theme.muted = t.surface.mix(t.accent, if t.is_dark() { 0.26 } else { 0.16 });
                                            }
                                            let mut current = self.active;
                                            let clicked = ui.with_theme(row_theme, |ui| {
                                                ui.sidebar_item(&mut current, Some(i), title)
                                                    .icon(agent)
                                                    .tooltip(title)
                                                    .clicked()
                                            });
                                            if clicked {
                                                selected = Some(i);
                                            }
                                            // 每行直接提供归档/恢复和删除，标签带标题以区分非当前行。
                                            let action = if archived { "恢复" } else { "归档" };
                                            if ui
                                                .button(action)
                                                .icon(if archived { Icon::RotateCcw } else { Icon::Archive })
                                                .icon_only()
                                                .small()
                                                .ghost()
                                                .disabled(busy)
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
                                                .disabled(busy)
                                                .tooltip("删除")
                                                .aria_label(format!("删除 {title}"))
                                                .clicked()
                                            {
                                                ui.open_dialog(("delete-chat-row", self.workspace.generation, i));
                                            }
                                        });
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
                let chat = &self.history[i];
                ui.text(chat.label())
                    .w_fill()
                    .truncate()
                    .font_semibold()
                    .tooltip(chat.label());
                if chat.archived {
                    ui.badge("已归档").warning();
                }
                if ui
                    .button(if self.workspace.more {
                        "收起操作"
                    } else {
                        "更多"
                    })
                    .icon(Icon::More).icon_only().tooltip("会话操作")
                    .small()
                    .ghost()
                    .clicked()
                {
                    self.workspace.more = !self.workspace.more;
                    self.workspace.title_draft.clone_from(&chat.title);
                    if self.workspace.more {
                        self.git.close();
                        self.files.close();
                        self.terminal.close();
                    }
                }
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
                    self.terminal.toggle(&cwd);
                    if opening {
                        self.workspace.more = false;
                    }
                }
            }
            ui.button("AI 设置").icon(Icon::Settings).icon_only().small().ghost()
                .tooltip("AI 设置").clicked()
        });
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
                let old = std::mem::replace(&mut self.history[i].title, self.workspace.title_draft.clone());
                if !self.save(db) {
                    self.history[i].title = old;
                }
            }
        }
        open_settings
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
        self.git.pump();
        let action = {
            let panel = &self.git;
            let t = ui.theme();
            ui.column()
                .w_fill()
                .gap(8)
                .p(10)
                .rounded(14)
                .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
                .border(1, t.border.alpha(0.85))
                .children(|ui| git_panel_content(ui, panel, t))
        };
        if action.refresh {
            self.git.refresh(ui.waker());
        }
        if let Some((group, file)) = action.toggle {
            self.git.toggle_file(group, &file, ui.waker());
        }
    }

    fn files_panel(&mut self, ui: &mut Ui<'_>) {
        self.files.pump();
        let t = ui.theme();
        let window_h = ui.window_size().1;
        // 目录树与文件预览共享窗口一半的高度预算，再预留卡片内边距、顶行与间隔。
        let content_budget = (window_h * 0.5 - 64.).max(96.);
        let tree_max = (window_h * 0.28).min(content_budget * 0.6).max(48.);
        let preview_max = (content_budget - tree_max).max(48.);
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
                files_panel_header(ui, &self.files, t);
                if matches!(self.files.dir_state(""), Some(DirState::Ready(_))) {
                    ui.scroll().w_fill().max_h(tree_max).children(|ui| {
                        ui.column().w_fill().gap(8).children(|ui| {
                            files_tree(ui, &self.files, "", 0, &mut action, t);
                        });
                    });
                }
                if self.files.has_preview() {
                    ui.column().w_fill().h(1).bg(t.border.alpha(0.6)).children(|_| {});
                    ui.scroll()
                        .w_fill()
                        .max_h(preview_max)
                        .children(|ui| self.files.preview(ui));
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
        if let Some(rel) = action.dir {
            self.files.toggle_dir(&rel, ui.waker());
        }
        if let Some(rel) = action.file {
            self.files.toggle_file(&rel, ui.waker());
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
        let running = self.terminal.is_running();
        let label = self.terminal.status_label();
        let notice = self.terminal.notice().map(str::to_owned);
        let can_run = !running && !self.terminal.command().trim().is_empty();
        let mut run = false;
        let mut stop = false;
        let mut area = None;
        ui.column()
            .w_fill()
            .gap(8)
            .p(10)
            .rounded(14)
            .bg(t.surface.mix(t.background, 0.25).alpha(if t.is_dark() { 0.78 } else { 0.82 }))
            .border(1, t.border.alpha(0.85))
            .children(|ui| {
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    let submitted = ui
                        .text_input(self.terminal.command_mut())
                        .small()
                        .w_fill()
                        .placeholder("在当前目录运行命令")
                        .submitted();
                    if submitted {
                        run = true;
                    }
                    if ui.button("运行").small().primary().disabled(!can_run).clicked() {
                        run = true;
                    }
                });
                if let Some(label) = label.as_deref() {
                    if running {
                        ui.row().w_fill().items_center().gap(6).children(|ui| {
                            ui.text(label).text_sm().text_color(t.accent).w_fill();
                            if ui.button("停止").small().ghost().clicked() {
                                stop = true;
                            }
                        });
                    } else {
                        ui.text(label).text_sm().muted().w_fill();
                    }
                }
                if let Some(notice) = notice.as_deref() {
                    ui.text(notice)
                        .text_sm()
                        .text_color(t.warning)
                        .w_fill()
                        .truncate()
                        .tooltip(notice);
                }
                if self.terminal.truncated() {
                    ui.text("输出过长，仅显示末尾")
                        .text_sm()
                        .text_color(t.warning)
                        .w_fill();
                }
                if !self.terminal.output().is_empty() {
                    let output_max_h = ui.window_size().1 * 0.45;
                    let (_, response) = ui
                        .scroll()
                        .w_fill()
                        .max_h(output_max_h)
                        .children_with_response(|ui| {
                            ui.text(self.terminal.output()).mono().text_sm().w_fill();
                        });
                    area = Some(response);
                }
            });
        if let Some(area) = area
            && self.terminal.take_scroll_end()
        {
            ui.scroll_to_end(&area);
        }
        if run {
            self.terminal.run(ui.waker());
        }
        if stop {
            self.terminal.stop();
        }
    }

    fn conversation(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        if let Some(i) = self.active {
            let activity = self.run.as_ref().filter(|r| r.owner == i).map(super::Flight::status);
            let chat = &mut self.history[i];
            if ui.key(("messages", self.workspace.generation, i), |ui| {
                chat.view.show(ui, &chat.turns, &mut chat.draft, &mut chat.pictures, &mut self.thumbs, db, self.settings.folds, activity)
            }) {
                self.focus_input = true;
            }
            if let Some(index) = chat.view.retry.take()
                && let Err(e) = self.retry(db, index)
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
struct GitPanelAction {
    refresh: bool,
    toggle: Option<(git::Group, git::File)>,
}

fn status_color(status: char, t: Theme) -> Color {
    match status {
        'A' => t.success,
        'D' => t.danger,
        'M' | 'R' | 'C' | 'T' | 'U' => t.warning,
        _ => t.muted_foreground,
    }
}

fn git_panel_content(ui: &mut Ui<'_>, panel: &git::Panel, t: Theme) -> GitPanelAction {
    let mut action = GitPanelAction::default();
    ui.row().w_fill().items_center().gap(8).children(|ui| {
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
    let Some(StatusState::Ready(status)) = panel.status() else {
        return action;
    };
    if status.is_clean() {
        ui.text("工作区干净").text_sm().muted().w_fill();
        return action;
    }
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
                Some(DiffState::Ready(changes)) => {
                    for change in changes {
                        change.show(ui);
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
    action
}


#[derive(Default)]
struct FilesPanelAction {
    dir: Option<String>,
    file: Option<String>,
    reveal: Option<String>,
    open: Option<String>,
}

fn files_panel_header(ui: &mut Ui<'_>, panel: &files::Panel, t: Theme) {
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
    });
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
        click_button(&mut ctx, &mut target, &mut app, "恢复 甲对话");
        assert!(!app.assistant.history[0].archived);
        assert_eq!(app.assistant.active, Some(1));
        app.assistant.show_archived = false;
        ctx.frame(&mut target, &mut app);

        // 删除非当前行只移除目标；当前索引随之前移，当前草稿保持。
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
        click_button(&mut ctx, &mut target, &mut app, "归档 乙对话");
        assert!(app.assistant.history[0].archived);
        assert_eq!(app.assistant.active, Some(1));
        assert_eq!(app.assistant.history[1].draft, "丙对话草稿");
        assert_eq!(app.assistant.session().cwd, cwd_c.to_string_lossy());
        app.assistant.show_archived = true;
        ctx.frame(&mut target, &mut app);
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
