//! 侧栏和消息区分别滚动；标题和输入面板不进入滚动容器。
use super::{Assistant, Chat};
use cpui::{Align, IconName as Icon, Ui};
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
}

impl Workspace {
    pub(super) fn switch(&mut self) {
        self.history_open = false;
        self.more = false;
        self.options = false;
    }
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

impl Assistant {
    /// 宿主传入剩余的整块区域。窄屏历史和对话互斥，宽屏收起侧栏后释放全部宽度。
    /// 返回是否请求宿主打开现有的 AI 设置页。
    pub fn ui(&mut self, ui: &mut Ui<'_>, db: &Connection) -> bool {
        let mut open_settings = false;
        let wide = ui.available_width() >= 750.;
        let t = ui.theme();
        ui.row().fill().gap(0).children(|ui| {
            if !wide && self.workspace.history_open {
                ui.column()
                    .fill()
                    .gap(10).p(16)
                    .children(|ui| self.sidebar(ui, false));
                return;
            }
            if wide && !self.workspace.collapsed {
                ui.column()
                    .w(248)
                    .h_fill()
                    .gap(10)
                    .px(12).py(16)
                    .bg(t.surface.mix(t.background, 0.35).alpha(0.54))
                    .children(|ui| self.sidebar(ui, true));
            }
            ui.key("conversation", |ui| {
                ui.column().fill().items_center().children(|ui| {
                    ui.column().fill().max_w(920).px(if wide { 26 } else { 12 }).py(18).gap(10).children(|ui| {
                        open_settings = self.header(ui, db, wide);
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
                        self.composer(ui, db);
                    });
                });
            });
        });
        open_settings
    }

    fn sidebar(&mut self, ui: &mut Ui<'_>, wide: bool) {
        ui.row().w_fill().items_center().drag_window().children(|ui| {
            ui.text("项目会话").font_semibold().text_size(16).w_fill();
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
        // 使用完整路径分组，不把同名目录合并，也不为每次搜索重新生成 Markdown。
        // 分组键借用会话与设置里的路径，避免每帧为所有匹配会话复制路径。
        let query = self.filter.trim();
        let mut groups = BTreeMap::<&str, Vec<usize>>::new();
        for (i, chat) in self.history.iter().enumerate().rev() {
            if chat.archived == self.show_archived && chat.matches(query) {
                let path = chat
                    .session
                    .as_ref()
                    .map_or(self.settings.cwd.as_str(), |s| s.cwd.as_str())
                    .trim();
                groups.entry(path).or_default().push(i);
            }
        }
        // 同名项目计数只遍历一次分组键，避免每个项目再扫全部路径。
        let mut leaf_counts = HashMap::<&str, usize>::new();
        for &path in groups.keys() {
            *leaf_counts.entry(project_display_name(path)).or_default() += 1;
        }
        let mut selected = None;
        let mut new_in_project: Option<String> = None;
        let t = ui.theme();
        let active_new_cwd = (self.active.is_none() && !self.reviewing)
            .then(|| {
                self.new_chat
                    .session
                    .as_ref()
                    .map_or(self.settings.cwd.as_str(), |s| s.cwd.as_str())
                    .trim()
            });
        ui.scroll().fill().gap(4).scrollbar_gutter().children(|ui| {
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
                    // 项目树头行：折叠箭头 + 文件夹图标 + 项目名 + 计数 + 就地新建对话按钮。
                    ui.row()
                        .w_fill()
                        .gap(4)
                        .px(4)
                        .py(3)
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
                    // 缩进子树：细竖引导线 + 缩进对话行，直观体现项目-对话层级。
                    ui.row().w_fill().pl(10).gap(6).items_stretch().children(|ui| {
                        ui.column()
                            .w(1)
                            .my(2)
                            .bg(t.border.alpha(0.75))
                            .children(|_| {});
                        ui.column().w_fill().gap(2).children(|ui| {
                            for &i in items {
                                let chat = &self.history[i];
                                let title = chat.label();
                                ui.key(i, |ui| {
                                    ui.row().w_fill().items_center().gap(4).children(|ui| {
                                        if let Some(run) = self.run.as_ref().filter(|r| r.owner == i) {
                                            let color = if run.approval.is_some() { t.warning } else { t.accent };
                                            ui.column().w(7).h(7).rounded_full().bg(color).children(|_| {});
                                        }
                                        // 导航项会按实际剩余宽度省略长标题，悬停仍能看到全名。
                                        let mut current = self.active;
                                        if ui
                                            .sidebar_item(&mut current, Some(i), title)
                                            .icon(Icon::MessageSquare)
                                            .tooltip(title)
                                            .clicked()
                                        {
                                            selected = Some(i);
                                        }
                                    });
                                });
                            }
                        });
                    });
                });
            }
        });
        if let Some(path) = new_in_project {
            self.start_project_chat(path);
        } else if let Some(i) = selected {
            self.select_chat(Some(i), false);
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
                if ui.button("新对话").small().outline().clicked() {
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
                }
            } else {
                ui.text(if self.reviewing {
                    "复核草稿"
                } else {
                    "新会话"
                })
                .w_fill().font_semibold();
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
            // 危险确认默认聚焦取消，避免连续回车误删。
            let remove = ui.alert_dialog(dialog, "删除这段对话？")
                .description("再次点击「确认删除」将移除该对话及其全部消息，无法恢复。")
                .cancel("取消").confirm("确认删除").danger().confirmed() && !busy;
            // 失败时保留原会话、输入和折叠状态，避免下一次保存误提交失败的操作。
            if remove {
                let chat = self.history.remove(i);
                if self.save(db) {
                    self.workspace.generation += 1;
                    self.select_chat(None, false);
                } else {
                    self.history.insert(i, chat);
                }
            } else if toggle_archive {
                self.history[i].archived = !archived;
                if !self.save(db) {
                    self.history[i].archived = archived;
                }
            } else if save_title {
                let old = std::mem::replace(&mut self.history[i].title, self.workspace.title_draft.clone());
                if !self.save(db) {
                    self.history[i].title = old;
                }
            }
        }
        open_settings
    }

    fn conversation(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        if let Some(i) = self.active {
            let running = self.run.as_ref().is_some_and(|r| r.owner == i);
            let chat = &mut self.history[i];
            if ui.key(("messages", self.workspace.generation, i), |ui| {
                chat.view.show(ui, &chat.turns, running, &mut chat.draft, &mut chat.pictures, &mut self.thumbs, db, self.settings.folds)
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
            ui.column().fill().justify_center().items_center().gap(14).children(|ui| {
                ui.column().w(54).h(54).rounded(18).items_center().justify_center()
                    .bg(t.surface.mix(t.accent, 0.12)).children(|ui| {
                        ui.icon(Icon::Sparkle).size(28).text_color(t.accent);
                    });
                ui.text("今天想解决什么问题？").text_size(24).font_semibold();
                ui.text(if !self.new_chat.draft.is_empty() || !self.new_chat.pictures.empty() {
                    "补充问题细节，确认后发送。"
                } else if self.history.is_empty() {
                    "还没有对话，试试从下面的示例开始。"
                } else {
                    "从历史会话继续，或在下方开始新对话。"
                })
                    .text_sm().muted().w_fill().text_align(Align::Center);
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
    fn label(&self) -> &str {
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
}
