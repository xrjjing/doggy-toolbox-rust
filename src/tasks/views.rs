use super::*;
use cpui::Color;

const PAGES: [(Page, &str); 9] = [
    (Page::List, "列表"),
    (Page::Board, "看板"),
    (Page::Calendar, "日历"),
    (Page::Quadrant, "四象限"),
    (Page::Today, "今日"),
    (Page::Focus, "番茄钟"),
    (Page::Report, "统计"),
    (Page::Badges, "成就"),
    (Page::Settings, "设置"),
];
const STATUS: [(Status, &str); 3] = [
    (Status::NotStarted, "未开始"),
    (Status::InProgress, "进行中"),
    (Status::Completed, "已完成"),
];
const PRIORITY: [(u8, &str); 4] = [(0, "紧急"), (1, "高"), (2, "中"), (3, "低")];
const QUADS: [(u8, &str); 5] = [
    (0, "未分配"),
    (1, "重要且紧急"),
    (2, "重要不紧急"),
    (3, "紧急不重要"),
    (4, "不重要不紧急"),
];

#[derive(Default)]
pub(super) struct Filter {
    pub(super) query: String,
    pub(super) tag: String,
    pub(super) category: Option<u64>,
    pub(super) status: Option<Status>,
    pub(super) priority: Option<u8>,
    pub(super) quadrant: Option<u8>,
    overdue: bool,
}
impl Filter {
    pub(super) fn matches(&self, t: &Task, today: &str) -> bool {
        let q = self.query.trim().to_lowercase();
        self.status.is_none_or(|s| t.status == s)
            && self.priority.is_none_or(|p| p == t.priority)
            && self.category.is_none_or(|c| c == t.category)
            && self.quadrant.is_none_or(|v| v == t.quadrant)
            && (self.tag.is_empty() || t.tags.contains(&self.tag))
            && (!self.overdue || overdue(t, today))
            && (q.is_empty()
                || t.title.to_lowercase().contains(&q)
                || t.description.to_lowercase().contains(&q))
    }
    fn ui(&mut self, ui: &mut Ui<'_>, data: &Document) {
        let tags = data
            .tasks
            .iter()
            .flat_map(|t| t.tags.iter())
            .collect::<BTreeSet<_>>();
        if !tags.contains(&self.tag) {
            self.tag.clear();
        }
        let mut labels = vec![(String::new(), "全部标签".to_owned())];
        labels.extend(tags.into_iter().map(|v| (v.clone(), format!("#{v}"))));
        // 任务页顶栏：筛选区保留全部已改开关与重置，面板容器由调用方按视图统筹。
        ui.row()
            .w_fill()
            .items_center()
            .flex_wrap()
            .gap(8)
            .children(|ui| {
                let search = ui
                    .text_input(&mut self.query)
                    .placeholder("搜索标题或描述")
                    .w_fill()
                    .response();
                if ui.shortcut_pressed(crate::desktop::configured_shortcut("tasks.search")) {
                    ui.focus(&search);
                }
                ui.select(&mut self.tag, &labels)
                    .w(136)
                    .aria_label("按标签筛选");
                ui.switch(&mut self.overdue, "仅逾期");
                if ui.button("重置筛选").ghost().small().clicked() {
                    *self = Self::default()
                }
            });
        let cols = if ui.window_size().0 < 680. { 2 } else { 4 };
        ui.grid_cols(cols).w_fill().gap(8).children(|ui| {
            choose(ui, &mut self.category, "全部分类", &categories(data));
            choose(ui, &mut self.status, "全部状态", &STATUS);
            choose(ui, &mut self.priority, "全部优先级", &PRIORITY);
            choose(ui, &mut self.quadrant, "全部象限", &QUADS);
        });
    }
}
fn choose<T: Copy + PartialEq>(
    ui: &mut Ui<'_>,
    value: &mut Option<T>,
    all: &str,
    choices: &[(T, impl ToString)],
) {
    let mut options = vec![(None, all.to_owned())];
    options.extend(
        choices
            .iter()
            .map(|(v, label)| (Some(*v), label.to_string())),
    );
    ui.select(value, &options).w_fill().aria_label(all);
}
fn categories(data: &Document) -> Vec<(u64, String)> {
    let mut choices = vec![(0, "未分类".into())];
    choices.extend(data.categories.iter().map(|c| (c.id, c.label())));
    choices
}
fn overdue(t: &Task, today: &str) -> bool {
    !t.due.is_empty() && t.due.as_str() < today && t.status != Status::Completed
}
/// 当前月的 42 格日历（周一起始），日期字符串保持 `NaiveDate::to_string` 原样，供计数与 aria 复用。
fn calendar_cells(day: NaiveDate) -> Vec<(NaiveDate, String)> {
    let first = day.with_day(1).unwrap();
    let start = first - Days::new(first.weekday().num_days_from_monday().into());
    (0..42)
        .map(|offset| {
            let d = start + Days::new(offset);
            (d, d.to_string())
        })
        .collect()
}
/// 只统计命中当前 42 格的任务：任务 `due` 与格子日期原始字符串相等才计数，不为历史日期建表。
fn calendar_counts<'a>(
    cells: &'a [(NaiveDate, String)],
    tasks: &[Task],
    visible: &[usize],
) -> BTreeMap<&'a str, usize> {
    let mut counts: BTreeMap<_, _> = cells.iter().map(|(_, key)| (key.as_str(), 0)).collect();
    for &i in visible {
        if let Some(count) = counts.get_mut(tasks[i].due.as_str()) {
            *count += 1;
        }
    }
    counts
}
pub(super) fn blank_category() -> Category {
    Category {
        icon: "📁".into(),
        color: 0x3B82F6,
        ..Default::default()
    }
}

pub(super) struct Editor {
    pub(super) task: Task,
    tags: String,
}
impl Editor {
    fn open(task: Task) -> Self {
        Self {
            tags: task.tags.join(", "),
            task,
        }
    }
    fn form(&mut self, ui: &mut Ui<'_>, data: &Document) {
        let t = &mut self.task;
        ui.text(if t.id == 0 {
            "新建任务"
        } else {
            "编辑任务"
        })
        .font_semibold();
        ui.text_input(&mut t.title).placeholder("任务标题").w_fill();
        ui.text_input(&mut t.description)
            .multiline(3)
            .placeholder("描述")
            .w_fill();
        let cols = if ui.window_size().0 < 680. { 2 } else { 4 };
        ui.grid_cols(cols).w_fill().gap(8).children(|ui| {
            ui.select(&mut t.status, &STATUS)
                .w_fill()
                .aria_label("状态");
            ui.select(&mut t.priority, &PRIORITY)
                .w_fill()
                .aria_label("优先级");
            ui.select(&mut t.category, &categories(data))
                .w_fill()
                .aria_label("分类");
            ui.select(&mut t.quadrant, &QUADS)
                .w_fill()
                .aria_label("象限");
        });
        ui.text_input(&mut self.tags)
            .placeholder("标签，用逗号分隔")
            .w_fill();
        ui.separator();
        ui.row()
            .w_fill()
            .gap(8)
            .items_center()
            .flex_wrap()
            .children(|ui| {
                ui.text("截止").text_sm().muted();
                date_input(ui, &mut t.due);
                if ui.button("今天").outline().small().clicked() {
                    t.due = Local::now().date_naive().to_string();
                }
                ui.select(
                    &mut t.rule.cycle,
                    &[
                        (Cycle::Off, "不重复"),
                        (Cycle::Daily, "按天"),
                        (Cycle::Weekly, "按周"),
                        (Cycle::Monthly, "按月"),
                        (Cycle::Yearly, "按年"),
                    ],
                )
                .w(112);
            });
        if t.rule.cycle != Cycle::Off {
            rule_form(ui, &mut t.rule);
            ui.text(format!(
                "已生成 {} 次 · 保存后在列表点击“生成到期任务”，模板截止日随之顺延。",
                t.generated
            ))
            .text_sm()
            .muted();
        }
        ui.separator();
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.text(format!(
                "子任务  {}/{}",
                t.subtasks.iter().filter(|s| s.done).count(),
                t.subtasks.len()
            ))
            .font_semibold();
            ui.spacer();
            if ui.button("添加子任务").outline().small().clicked() {
                t.subtasks.push(Subtask::default());
            }
        });
        let len = t.subtasks.len();
        let mut change = None;
        for (i, s) in t.subtasks.iter_mut().enumerate() {
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.checkbox(&mut s.done, "完成");
                ui.text_input(&mut s.title)
                    .placeholder("子任务标题")
                    .w_fill();
                if ui.button("上移").disabled(i == 0).small().ghost().clicked() {
                    change = Some((i, Some(i.saturating_sub(1))))
                }
                if ui
                    .button("下移")
                    .disabled(i + 1 == len)
                    .small()
                    .ghost()
                    .clicked()
                {
                    change = Some((i, Some(i + 1)))
                }
                if ui.button("移除").ghost().small().clicked() {
                    change = Some((i, None))
                }
            });
        }
        if let Some((i, to)) = change {
            if let Some(j) = to {
                t.subtasks.swap(i, j);
            } else {
                t.subtasks.remove(i);
            }
        }
    }
}
fn date_input(ui: &mut Ui<'_>, value: &mut String) {
    let mut date = value
        .parse::<NaiveDate>()
        .ok()
        .and_then(|d| cpui::Date::new(d.year(), d.month() as u8, d.day() as u8));
    if ui
        .date_picker(&mut date)
        .placeholder("选择日期")
        .w(165)
        .changed()
    {
        *value = date
            .map(|d| format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()))
            .unwrap_or_default();
    }
    if !value.is_empty() && ui.button("清除").ghost().small().clicked() {
        value.clear();
    }
}
fn rule_form(ui: &mut Ui<'_>, r: &mut Rule) {
    ui.row().w_fill().gap(6).items_center().children(|ui| {
        ui.text("间隔");
        ui.number_input(&mut r.every, 1..=999).w(102);
        ui.select(
            &mut r.end,
            &[
                (End::Never, "一直重复"),
                (End::Count, "按次数结束"),
                (End::Date, "按日期结束"),
            ],
        )
        .w(145);
        match r.end {
            End::Count => {
                ui.number_input(&mut r.count, 1..=9999).w(105);
                ui.text("次");
            }
            End::Date => date_input(ui, &mut r.until),
            End::Never => {}
        }
    });
    if r.cycle == Cycle::Weekly {
        ui.row().w_fill().gap(8).children(|ui| {
            for (v, label) in r
                .weekdays
                .iter_mut()
                .zip(["周一", "周二", "周三", "周四", "周五", "周六", "周日"])
            {
                ui.toggle(v, label).small().outline();
            }
        });
    } else if r.cycle == Cycle::Monthly {
        ui.row().gap(6).items_center().children(|ui| {
            ui.text("每月第几天（0 表示沿用截止日）");
            ui.number_input(&mut r.month_day, 0..=31).w(110);
        });
    }
}

impl Tasks {
    pub fn sidebar(&mut self, ui: &mut Ui<'_>, active: bool) -> bool {
        use cpui::IconName::*;
        // 保留编辑中的任务，不能通过切换视图丢弃草稿。
        if self.editor.is_some() {
            return ui.button("返回任务编辑").icon(Edit).ghost().clicked();
        }
        let icons = [List, SplitView, Calendar, Modules, Sun, Timer, Diagram, Award, Settings];
        let mut selected = active.then_some(self.page);
        for ((id, name), icon) in PAGES.into_iter().zip(icons) {
            if id == Page::Focus { ui.sidebar_label("专注与统计"); }
            ui.sidebar_item(&mut selected, Some(id), name).icon(icon);
        }
        if let Some(page) = selected && (!active || self.page != page) {
            self.page = page;
            return true;
        }
        false
    }

    pub(super) fn workspace(&mut self, ui: &mut Ui<'_>, db: &Connection, inline_tabs: bool) {
        let now = Local::now();
        let today = now.date_naive();
        self.clock_bar(ui, db, now.timestamp());
        if !self.notice.is_empty() {
            ui.text(&self.notice).w_fill().text_sm();
        }
        if self.editor.is_some() {
            self.edit(ui, db);
            return;
        }
        if inline_tabs { ui.tabs(&mut self.page, &PAGES).line().aria_label("待办视图"); }
        for (id, (page, _)) in ["tasks.page1", "tasks.page2", "tasks.page3", "tasks.page4"]
            .into_iter()
            .zip(PAGES)
        {
            if ui.shortcut_pressed(crate::desktop::configured_shortcut(id)) {
                self.page = page;
            }
        }
        if ui.shortcut_pressed(crate::desktop::configured_shortcut("tasks.today")) {
            self.page = Page::Today;
        }
        if ui.shortcut_pressed(crate::desktop::configured_shortcut("tasks.new")) {
            self.new_task(today);
            return;
        }
        match self.page {
            Page::Settings => self.options(ui, db),
            Page::Focus => self.focus(ui, db, now.timestamp()),
            Page::Report => self.report(ui, today),
            Page::Badges => self.badges(ui, today),
            _ => self.tasks_view(ui, db, today),
        }
    }
    fn new_task(&mut self, today: NaiveDate) {
        let mut t = Task::new();
        match self.page {
            Page::Calendar => t.due = self.day.to_string(),
            Page::Today => t.due = today.to_string(),
            _ => {}
        }
        if self.page != Page::Today {
            t.category = self.filter.category.unwrap_or(0);
            t.status = self.filter.status.unwrap_or_default();
            t.priority = self.filter.priority.unwrap_or(2);
            t.quadrant = self.filter.quadrant.unwrap_or(0);
            if !self.filter.tag.is_empty() {
                t.tags.push(self.filter.tag.clone());
            }
        }
        self.editor = Some(Editor::open(t));
        self.notice.clear();
    }
    fn edit(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let mut e = self.editor.take().unwrap();
        let mut save_clicked = false;
        let mut cancel_clicked = false;
        let dialog = ("delete-task", e.task.id);
        crate::desktop::panel(ui).children(|ui| {
            ui.key(("任务编辑", e.task.id), |ui| e.form(ui, &self.data));
            ui.separator();
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if ui.button("保存任务").primary().clicked() {
                    save_clicked = true;
                }
                if ui.button("取消编辑").outline().clicked() {
                    cancel_clicked = true;
                }
                ui.spacer();
                if e.task.id != 0 && ui.button("删除任务").danger().clicked() {
                    ui.open_dialog(dialog);
                }
            });
        });
        let mut close = false;
        if save_clicked {
            e.task.tags = e
                .tags
                .split([',', '，'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            close = self.commit(db, |d| {
                d.save_task(e.task.clone(), &timestamp(Local::now().timestamp()))?;
                Ok("任务已保存".into())
            });
        } else if cancel_clicked {
            close = true;
            self.notice.clear();
        }
        if ui
            .alert_dialog(dialog, "删除这项任务？")
            .description("删除任务会同时移除子任务和该任务的专注记录，已生成的其他任务将保留。")
            .cancel("保留任务")
            .confirm("确认删除任务")
            .danger()
            .confirmed()
        {
            close = self.commit(db, |d| {
                d.delete_task(e.task.id);
                Ok("任务已删除".into())
            });
        }
        if !close {
            self.editor = Some(e);
        }
    }
    fn tasks_view(&mut self, ui: &mut Ui<'_>, db: &Connection, today: NaiveDate) {
        let date = today.to_string();
        let total = self.data.tasks.iter().filter(|t| t.due == date).count();
        let done = self
            .data
            .tasks
            .iter()
            .filter(|t| t.due == date && t.status == Status::Completed)
            .count();
        let focus = self
            .data
            .sessions
            .iter()
            .filter(|s| s.completed && s.started_at.starts_with(&date))
            .count();
        let has_recurring = self.data.tasks.iter().any(|t| t.rule.cycle != Cycle::Off);
        // 顶部工具条与筛选收口在同一白色面板内，同栏放置主动作与今日计数。
        let mut new_clicked = false;
        let mut gen_clicked = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .gap(8)
                .items_center()
                .flex_wrap()
                .children(|ui| {
                    if ui.button("新建任务").primary().clicked() {
                        new_clicked = true;
                    }
                    if has_recurring && ui.button("生成到期任务").outline().clicked() {
                        gen_clicked = true;
                    }
                    ui.spacer();
                    ui.text(format!("今日完成 {done}/{total}  ·  专注 {focus} 次"))
                        .muted()
                        .text_sm();
                });
            if self.page != Page::Today {
                ui.separator();
                self.filter.ui(ui, &self.data);
            }
        });
        if new_clicked {
            self.new_task(today);
            return;
        }
        if gen_clicked {
            self.commit(db, |d| {
                let count = d.generate(today, &timestamp(Local::now().timestamp()))?;
                Ok(format!("生成了 {count} 个任务"))
            });
        }
        let mut visible: Vec<_> = self
            .data
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                if self.page == Page::Today {
                    t.due == date
                } else {
                    self.filter.matches(t, &date)
                }
            })
            .map(|(i, _)| i)
            .collect();
        if self.page == Page::Calendar {
            self.calendar(ui, &visible, today);
            let selected = self.day.to_string();
            visible.retain(|&i| self.data.tasks[i].due == selected);
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text(format!("{selected}  ·  {} 项", visible.len()))
                    .font_semibold();
            });
        }
        if visible.is_empty() {
            crate::desktop::panel(ui).children(|ui| {
                ui.text("暂无匹配任务").text_sm().muted();
            });
            return;
        }
        let mut action = None;
        let narrow = ui.window_size().0 < 820.;
        // 列表与今日视图：每组一个独立面板，任务行用细分隔线串联，不叠卡片。
        // 看板与四象限视图：每列/象限一个独立面板，内部任务用 muted 轻量项区分。
        let mut group = |ui: &mut Ui<'_>, title: &str, items: Vec<usize>, compact: bool| {
            if !compact && items.is_empty() {
                return;
            }
            let t_theme = ui.theme();
            crate::desktop::panel(ui).children(|ui| {
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    ui.text(title).font_semibold();
                    ui.row()
                        .px(7)
                        .py(1)
                        .rounded_full()
                        .bg(t_theme.muted)
                        .children(|ui| {
                            ui.text(format!("{}", items.len()))
                                .text_size(12)
                                .muted();
                        });
                });
                if items.is_empty() {
                    ui.text("暂无任务").text_sm().muted();
                }
                for (pos, &idx) in items.iter().enumerate() {
                    let t = &self.data.tasks[idx];
                    if !compact && pos > 0 {
                        ui.separator();
                    }
                    ui.key(t.id, |ui| {
                        let body = |ui: &mut Ui<'_>| {
                            let mut done = t.status == Status::Completed;
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                if ui
                                    .checkbox(&mut done, "")
                                    .aria_label(format!("完成 {}", t.title))
                                    .changed()
                                {
                                    action = Some(Action::Status(
                                        idx,
                                        if done {
                                            Status::Completed
                                        } else {
                                            Status::NotStarted
                                        },
                                    ));
                                }
                                ui.text(&t.title).w_fill().font_semibold();
                                if ui.button("编辑").small().ghost().clicked() {
                                    action = Some(Action::Edit(idx));
                                }
                            });
                            let mut meta =
                                vec![format!("{}优先级", PRIORITY[t.priority as usize].1)];
                            if let Some(cat) = self.data.category(t.category) {
                                meta.push(cat.label());
                            }
                            if !t.due.is_empty() {
                                meta.push(format!(
                                    "{}{}",
                                    if overdue(t, &date) { "已逾期 " } else { "" },
                                    t.due
                                ));
                            }
                            if t.rule.cycle != Cycle::Off {
                                meta.push("重复".into());
                            }
                            if t.parent.is_some() {
                                meta.push("重复实例".into());
                            }
                            if !t.subtasks.is_empty() {
                                meta.push(format!(
                                    "子任务 {}/{}",
                                    t.subtasks.iter().filter(|s| s.done).count(),
                                    t.subtasks.len()
                                ));
                            }
                            let count = self
                                .data
                                .sessions
                                .iter()
                                .filter(|s| s.task == t.id && s.completed)
                                .count();
                            if count > 0 {
                                meta.push(format!("专注 {count} 次"));
                            }
                            meta.extend(t.tags.iter().map(|s| format!("#{s}")));
                            if overdue(t, &date) {
                                ui.text(meta.join(" · "))
                                    .w_fill()
                                    .text_sm()
                                    .text_color(t_theme.danger);
                            } else {
                                ui.text(meta.join(" · ")).w_fill().text_sm().muted();
                            }
                            ui.row()
                                .w_fill()
                                .gap(6)
                                .items_center()
                                .flex_wrap()
                                .children(|ui| {
                                    if self.page == Page::Quadrant {
                                        let mut q = t.quadrant;
                                        if ui.select(&mut q, &QUADS).w(136).changed() {
                                            action = Some(Action::Move(idx, q));
                                        }
                                    } else {
                                        let mut s = t.status;
                                        if ui.select(&mut s, &STATUS).w(112).changed() {
                                            action = Some(Action::Status(idx, s));
                                        }
                                    }
                                    if ui
                                        .button("专注")
                                        .disabled(self.data.clock.is_some())
                                        .small()
                                        .outline()
                                        .clicked()
                                    {
                                        action = Some(Action::Focus(t.id));
                                    }
                                    if !compact {
                                        ui.spacer();
                                        if ui
                                            .button("上移")
                                            .small()
                                            .ghost()
                                            .disabled(pos == 0)
                                            .clicked()
                                        {
                                            action = Some(Action::Swap(idx, items[pos - 1]));
                                        }
                                        if ui
                                            .button("下移")
                                            .small()
                                            .ghost()
                                            .disabled(pos + 1 == items.len())
                                            .clicked()
                                        {
                                            action = Some(Action::Swap(idx, items[pos + 1]));
                                        }
                                    }
                                });
                        };
                        if compact {
                            ui.column()
                                .w_fill()
                                .gap(6)
                                .p(9)
                                .rounded(t_theme.radius)
                                .bg(t_theme.muted)
                                .children(body);
                        } else {
                            ui.column().w_fill().gap(6).children(body);
                        }
                    });
                }
            });
        };
        if self.page == Page::Quadrant {
            let cols = if narrow { 1 } else { 2 };
            ui.grid_cols(cols).w_fill().gap(10).children(|ui| {
                for &(q, name) in &QUADS[1..] {
                    group(
                        ui,
                        name,
                        visible
                            .iter()
                            .copied()
                            .filter(|&i| self.data.tasks[i].quadrant == q)
                            .collect(),
                        true,
                    );
                }
            });
            group(
                ui,
                "未分配",
                visible
                    .iter()
                    .copied()
                    .filter(|&i| self.data.tasks[i].quadrant == 0)
                    .collect(),
                false,
            );
        } else {
            let board = self.page == Page::Board;
            let mut columns = |ui: &mut Ui<'_>| {
                for (s, title) in STATUS {
                    group(
                        ui,
                        title,
                        visible
                            .iter()
                            .copied()
                            .filter(|&i| self.data.tasks[i].status == s)
                            .collect(),
                        board,
                    );
                }
            };
            if board {
                let cols = if narrow { 1 } else { 3 };
                ui.grid_cols(cols).w_fill().gap(10).children(columns);
            } else {
                columns(ui);
            }
        }
        if let Some(action) = action {
            self.apply(db, action);
        }
    }
    fn apply(&mut self, db: &Connection, action: Action) {
        let now = Local::now().timestamp();
        if let Action::Edit(i) = action {
            self.editor = Some(Editor::open(self.data.tasks[i].clone()));
            self.notice.clear();
            return;
        }
        self.commit(db, |d| {
            match action {
                Action::Edit(_) => unreachable!(),
                Action::Status(i, s) => d.tasks[i].set_status(s, &timestamp(now)),
                Action::Move(i, q) => d.tasks[i].quadrant = q,
                Action::Swap(a, b) => d.tasks.swap(a, b),
                Action::Focus(id) => {
                    d.start_clock(Some(id), d.settings.work, now)?;
                    return Ok("专注已开始".into());
                }
            }
            Ok("任务已更新".into())
        });
    }
    fn calendar(&mut self, ui: &mut Ui<'_>, visible: &[usize], today: NaiveDate) {
        // 日历独立成板，头部月份导航与周网格在同板内用细分隔线区隔。
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .gap(8)
                .items_center()
                .flex_wrap()
                .children(|ui| {
                    ui.text(self.day.format("%Y 年 %m 月")).font_semibold();
                    ui.spacer();
                    if ui.button("上月").small().outline().clicked() {
                        self.day = self
                            .day
                            .checked_sub_months(Months::new(1))
                            .unwrap_or(self.day);
                    }
                    if ui.button("回到今天").small().ghost().clicked() {
                        self.day = today;
                    }
                    if ui.button("下月").small().outline().clicked() {
                        self.day = self
                            .day
                            .checked_add_months(Months::new(1))
                            .unwrap_or(self.day);
                    }
                });
            ui.separator();
            let cells = calendar_cells(self.day);
            let month = self.day.month();
            let counts = calendar_counts(&cells, &self.data.tasks, visible);
            ui.row().w_fill().gap(4).children(|ui| {
                for day in ["周一", "周二", "周三", "周四", "周五", "周六", "周日"] {
                    ui.text(day).w_fill().text_sm().muted();
                }
            });
            for week in 0..6 {
                ui.row().w_fill().gap(4).children(|ui| {
                    for day in 0..7 {
                        let (d, key) = &cells[week * 7 + day];
                        let mut label = d.day().to_string();
                        let n = counts[key.as_str()];
                        if n > 0 {
                            label.push_str(&format!(" · {n}"));
                        }
                        let button = ui.button(label).small().w_fill().aria_label(key.as_str());
                        let button = if *d == self.day {
                            button.primary()
                        } else if d.month() != month {
                            button.ghost()
                        } else {
                            button.outline()
                        };
                        if button.clicked() {
                            self.day = *d;
                        }
                    }
                });
            }
        });
    }
    fn options(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        crate::desktop::setting_section(ui, "默认视图与番茄钟", "选择打开任务时的视图，时长以分钟计。", |ui| {
            ui.segmented(&mut self.settings.view).aria_label("默认视图").w_fill().children(|g| {
                for &(page, name) in &PAGES[..4] { g.item(page, name); }
            });
            let cols = if ui.window_size().0 < 640. { 1 } else { 3 };
            ui.grid_cols(cols).w_fill().gap(12).children(|ui| {
                for (label, minutes, max) in [
                    ("专注", &mut self.settings.work, 120),
                    ("短休息", &mut self.settings.rest, 60),
                    ("长休息", &mut self.settings.long_rest, 60),
                ] {
                    ui.column().w_fill().gap(6).children(|ui| {
                        ui.text(label).muted().text_sm();
                        ui.number_input(minutes, 1..=max).w_fill().aria_label(label);
                    });
                }
            });
            if ui.button("保存设置").primary().clicked() {
                let settings = self.settings.clone();
                self.commit(db, |d| {
                    d.settings = settings;
                    Ok("设置已保存".into())
                });
            }
        });
        let mut save_cat = false;
        let mut cancel_cat = false;
        crate::desktop::setting_section(ui, "分类管理", "维护任务分类图标与颜色；删除分类后已有任务移至未分类。", |ui| {
            for (idx, cat) in self.data.categories.iter().enumerate() {
                if idx > 0 {
                    ui.separator();
                }
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.column()
                        .w(10)
                        .h(10)
                        .rounded_full()
                        .bg(Color::hex(cat.color))
                        .children(|_| {});
                    ui.text(cat.label()).w_fill();
                    if ui.button("编辑分类").small().ghost().clicked() {
                        self.category = cat.clone();
                    }
                });
            }
            ui.separator();
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    ui.text_input(&mut self.category.icon)
                        .placeholder("图标")
                        .w(68);
                    ui.text_input(&mut self.category.name)
                        .placeholder("分类名称")
                        .w_fill();
                    ui.select(
                        &mut self.category.color,
                        &[
                            (0x3B82F6, "蓝色"),
                            (0x8B5CF6, "紫色"),
                            (0x10B981, "绿色"),
                            (0x6B7280, "灰色"),
                            (0xE07A5F, "红色"),
                            (0xf59e0b, "橙色"),
                        ],
                    )
                    .w(96);
                    if ui
                        .button(if self.category.id == 0 {
                            "添加分类"
                        } else {
                            "保存分类"
                        })
                        .primary()
                        .clicked()
                    {
                        save_cat = true;
                    }
                    if self.category.id != 0 {
                        if ui.button("取消").outline().clicked() {
                            cancel_cat = true;
                        } else if ui.button("删除分类").danger().clicked() {
                            ui.open_dialog(("delete-category", self.category.id));
                        }
                    }
                });
        });
        if save_cat {
            let cat = self.category.clone();
            if self.commit(db, |d| {
                d.save_category(cat)?;
                Ok("分类已保存".into())
            }) {
                self.category = blank_category();
            }
        } else if cancel_cat {
            self.category = blank_category();
        }
        let id = self.category.id;
        if ui
            .alert_dialog(("delete-category", id), "删除这个分类？")
            .description("该分类下的任务将保留并移至未分类。")
            .cancel("取消")
            .confirm("确认删除分类")
            .danger()
            .confirmed()
            && self.commit(db, |d| {
                d.delete_category(id);
                Ok("分类已删除".into())
            })
        {
            self.category = blank_category();
            if self.filter.category == Some(id) {
                self.filter.category = None;
            }
        }
        ui.text(format!(
            "快捷键：{} 新建 · 视图 {}/{}/{}/{} · {} 今日 · {} 搜索",
            crate::desktop::configured_shortcut("tasks.new"),
            crate::desktop::configured_shortcut("tasks.page1"),
            crate::desktop::configured_shortcut("tasks.page2"),
            crate::desktop::configured_shortcut("tasks.page3"),
            crate::desktop::configured_shortcut("tasks.page4"),
            crate::desktop::configured_shortcut("tasks.today"),
            crate::desktop::configured_shortcut("tasks.search"),
        ))
            .text_sm()
            .muted();
    }
}
enum Action {
    Edit(usize),
    Status(usize, Status),
    Move(usize, u8),
    Swap(usize, usize),
    Focus(u64),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn due_task(due: &str) -> Task {
        Task {
            title: due.into(),
            due: due.into(),
            ..Task::new()
        }
    }
    #[test]
    fn calendar_counts_match_raw_due_strings_only_in_visible_cells() {
        let tasks = [
            due_task("2024-02-29"),
            due_task("2024-03-05"),
            due_task("2024-03-05"),
            due_task(""),
            due_task("2024-3-5"),
            due_task("2024-04-08"),
        ];
        let cells = calendar_cells("2024-03-01".parse().unwrap());
        let visible: Vec<_> = (0..tasks.len()).collect();
        let counts = calendar_counts(&cells, &tasks, &visible);
        let mut original = BTreeMap::new();
        for &i in &visible {
            *original.entry(tasks[i].due.as_str()).or_insert(0usize) += 1;
        }
        for (_, key) in &cells {
            assert_eq!(
                counts[key.as_str()],
                original.get(key.as_str()).copied().unwrap_or(0)
            );
        }
        assert_eq!(counts.get("2024-04-08"), None);
    }
}
