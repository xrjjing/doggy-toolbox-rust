//! 待办工作区。宿主提供滚动容器和数据库；所有持久状态共用 tasks 文档。
use crate::store;
use chrono::{Datelike, Days, Local, Months, NaiveDate, TimeZone};
use cpui::Ui;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

mod reports;
#[cfg(test)]
mod tests;
mod views;

const KEY: &str = "tasks";
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    #[default]
    NotStarted,
    InProgress,
    Completed,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum Page {
    #[default]
    List,
    Board,
    Calendar,
    Quadrant,
    Today,
    Focus,
    Report,
    Badges,
    Settings,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Subtask {
    title: String,
    done: bool,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Category {
    id: u64,
    name: String,
    icon: String,
    color: u32,
}
impl Category {
    fn label(&self) -> String {
        format!("{} {}", self.icon, self.name)
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Settings {
    view: Page,
    work: u32,
    rest: u32,
    long_rest: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            view: Page::List,
            work: 25,
            rest: 5,
            long_rest: 15,
        }
    }
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Cycle {
    #[default]
    Off,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
enum End {
    #[default]
    Never,
    Count,
    Date,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rule {
    cycle: Cycle,
    every: u32,
    weekdays: [bool; 7],
    month_day: u32,
    end: End,
    count: u32,
    until: String,
}
impl Default for Rule {
    fn default() -> Self {
        Self {
            cycle: Cycle::Off,
            every: 1,
            weekdays: [false; 7],
            month_day: 0,
            end: End::Never,
            count: 1,
            until: String::new(),
        }
    }
}
impl Rule {
    // 与原服务一致：指定星期时，先跨过 N-1 个整周，再找第一个命中的星期。
    fn next(&self, date: NaiveDate) -> Option<NaiveDate> {
        let n = self.every.max(1);
        match self.cycle {
            Cycle::Off => None,
            Cycle::Daily => date.checked_add_days(Days::new(n.into())),
            Cycle::Weekly if self.weekdays.contains(&true) => {
                let skip = (u64::from(n) - 1) * 7;
                (skip.max(1)..=skip + 7)
                    .filter_map(|d| date.checked_add_days(Days::new(d)))
                    .find(|d| self.weekdays[d.weekday().num_days_from_monday() as usize])
            }
            Cycle::Weekly => date.checked_add_days(Days::new(u64::from(n) * 7)),
            Cycle::Monthly => {
                let first = date.with_day(1)?.checked_add_months(Months::new(n))?;
                let last = first.checked_add_months(Months::new(1))?.pred_opt()?.day();
                first.with_day(last.min(if self.month_day == 0 {
                    date.day()
                } else {
                    self.month_day
                }))
            }
            Cycle::Yearly => date.checked_add_months(Months::new(n.checked_mul(12)?)),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Task {
    id: u64,
    title: String,
    description: String,
    status: Status,
    priority: u8,
    quadrant: u8,
    category: u64,
    due: String,
    tags: Vec<String>,
    subtasks: Vec<Subtask>,
    rule: Rule,
    generated: u32,
    parent: Option<u64>,
    created_at: String,
    completed_at: Option<String>,
}
impl Task {
    fn new() -> Self {
        Self {
            priority: 2,
            ..Self::default()
        }
    }
    fn set_status(&mut self, status: Status, now: &str) {
        self.status = status;
        if status != Status::Completed {
            self.completed_at = None;
        } else if self.completed_at.is_none() {
            self.completed_at = Some(now.into());
        }
    }
    fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() {
            return Err("请填写任务标题".into());
        }
        if self.subtasks.iter().any(|s| s.title.trim().is_empty()) {
            return Err("子任务标题不能为空".into());
        }
        if self.priority > 3 || self.quadrant > 4 {
            return Err("任务优先级或象限无效".into());
        }
        if !self.due.is_empty() && self.due.parse::<NaiveDate>().is_err() {
            return Err("截止日期无效".into());
        }
        if self.rule.cycle != Cycle::Off {
            if self.due.is_empty() {
                return Err("重复任务必须设置截止日期".into());
            }
            if self.rule.end == End::Date
                && (self.rule.until.parse::<NaiveDate>().is_err() || self.rule.until < self.due)
            {
                return Err("请选择不早于截止日期的结束日期".into());
            }
        }
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Session {
    task: u64,
    started_at: String,
    minutes: u32,
    ended_at: Option<String>,
    completed: bool,
}
#[derive(Clone, Serialize, Deserialize)]
struct Clock {
    // None 表示休息；专注对应最后一条未结束记录。暂停时只留剩余秒数，跨重启不偷跑。
    task: Option<u64>,
    minutes: u32,
    remaining: i64,
    deadline: Option<i64>,
}
impl Clock {
    fn left(&self, now: i64) -> i64 {
        self.deadline
            .map_or(self.remaining, |d| d.saturating_sub(now).max(0))
    }
    fn toggle(&mut self, now: i64) {
        self.remaining = self.left(now);
        self.deadline = if self.deadline.is_some() {
            None
        } else {
            Some(now + self.remaining)
        };
    }
    fn reset(&mut self) {
        self.deadline = None;
        self.remaining = i64::from(self.minutes) * 60;
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Document {
    last_id: u64,
    tasks: Vec<Task>,
    categories: Vec<Category>,
    settings: Settings,
    sessions: Vec<Session>,
    clock: Option<Clock>,
    unlocked: BTreeMap<String, String>,
}
impl Default for Document {
    fn default() -> Self {
        let categories = [
            ("工作", "💼", 0x3B82F6),
            ("学习", "📚", 0x8B5CF6),
            ("生活", "🏠", 0x10B981),
            ("其他", "📌", 0x6B7280),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, icon, color))| Category {
            id: i as u64 + 1,
            name: name.into(),
            icon: icon.into(),
            color,
        })
        .collect();
        Self {
            last_id: 4,
            tasks: vec![],
            categories,
            settings: Settings::default(),
            sessions: vec![],
            clock: None,
            unlocked: BTreeMap::new(),
        }
    }
}
fn timestamp(now: i64) -> String {
    Local
        .timestamp_opt(now, 0)
        .single()
        .unwrap()
        .format("%Y-%m-%dT%H:%M:%S")
        .to_string()
}
impl Document {
    fn task(&self, id: u64) -> Option<&Task> {
        self.tasks.iter().find(|t| t.id == id)
    }
    fn category(&self, id: u64) -> Option<&Category> {
        self.categories.iter().find(|c| c.id == id)
    }
    fn allocate(&mut self) -> Result<u64, String> {
        self.last_id = self.last_id.checked_add(1).ok_or("编号已满")?;
        Ok(self.last_id)
    }
    fn save_task(&mut self, mut task: Task, now: &str) -> Result<(), String> {
        task.validate()?;
        task.title = task.title.trim().into();
        task.description = task.description.trim().into();
        for subtask in &mut task.subtasks {
            subtask.title = subtask.title.trim().into();
        }
        if task.category != 0 && self.category(task.category).is_none() {
            return Err("分类已不存在".into());
        }
        task.set_status(task.status, now);
        if task.id == 0 {
            task.id = self.allocate()?;
            task.created_at = now.into();
            self.tasks.push(task);
        } else {
            let old = self
                .tasks
                .iter_mut()
                .find(|t| t.id == task.id)
                .ok_or("任务不存在")?;
            if old.rule != task.rule {
                task.generated = 0;
            }
            *old = task;
        }
        Ok(())
    }
    fn delete_task(&mut self, id: u64) {
        self.tasks.retain(|t| t.id != id);
        self.sessions.retain(|s| s.task != id);
        if self.clock.as_ref().is_some_and(|c| c.task == Some(id)) {
            self.clock = None;
        }
    }
    fn save_category(&mut self, mut cat: Category) -> Result<(), String> {
        cat.name = cat.name.trim().into();
        if cat.name.is_empty() {
            return Err("请填写分类名称".into());
        }
        if cat.id == 0 {
            cat.id = self.allocate()?;
            self.categories.push(cat);
        } else {
            let id = cat.id;
            *self
                .categories
                .iter_mut()
                .find(|c| c.id == id)
                .ok_or("分类不存在")? = cat;
        }
        Ok(())
    }
    fn delete_category(&mut self, id: u64) {
        self.categories.retain(|c| c.id != id);
        for t in &mut self.tasks {
            if t.category == id {
                t.category = 0;
            }
        }
    }
    // 父任务是日期游标。只处理调用前的模板，每轮至多追平 100 次，不复制子任务或重复规则。
    fn generate(&mut self, today: NaiveDate, now: &str) -> Result<usize, String> {
        let before = self.tasks.len();
        let mut seen: BTreeSet<_> = self
            .tasks
            .iter()
            .filter_map(|t| Some((t.parent?, t.due.clone())))
            .collect();
        for i in 0..before {
            for _ in 0..100 {
                let parent = &self.tasks[i];
                let rule = &parent.rule;
                if rule.cycle == Cycle::Off
                    || (rule.end == End::Count && parent.generated >= rule.count)
                {
                    break;
                }
                let due = parent.due.parse().map_err(|_| "重复任务的截止日期无效")?;
                if due > today {
                    break;
                }
                let next = rule.next(due).ok_or("重复日期超出范围")?;
                if rule.end == End::Date {
                    let until = rule
                        .until
                        .parse::<NaiveDate>()
                        .map_err(|_| "结束日期无效")?;
                    if today > until || next > until {
                        break;
                    }
                }
                let due = next.to_string();
                if !seen.insert((parent.id, due.clone())) {
                    break;
                }
                let task = Task {
                    title: parent.title.clone(),
                    description: parent.description.clone(),
                    priority: parent.priority,
                    quadrant: parent.quadrant,
                    category: parent.category,
                    tags: parent.tags.clone(),
                    parent: Some(parent.id),
                    due: due.clone(),
                    ..Task::new()
                };
                self.save_task(task, now)?;
                self.tasks[i].generated += 1;
                self.tasks[i].due = due;
            }
        }
        Ok(self.tasks.len() - before)
    }
    fn start_clock(&mut self, task: Option<u64>, minutes: u32, now: i64) -> Result<(), String> {
        if self.clock.is_some() {
            return Err("请先结束当前计时".into());
        }
        if let Some(id) = task {
            self.task(id).ok_or("任务不存在")?;
            self.sessions.push(Session {
                task: id,
                started_at: timestamp(now),
                minutes,
                ended_at: None,
                completed: false,
            });
        }
        let seconds = i64::from(minutes) * 60;
        self.clock = Some(Clock {
            task,
            minutes,
            remaining: seconds,
            deadline: Some(now + seconds),
        });
        Ok(())
    }
    fn stop_clock(&mut self, now: i64, cancel: bool) -> Result<(), String> {
        let clock = self.clock.as_ref().ok_or("没有进行中的计时")?;
        if !cancel && clock.left(now) > 0 {
            return Err("尚未到时".into());
        }
        if let Some(id) = clock.task {
            let session = self
                .sessions
                .last_mut()
                .filter(|s| s.task == id && s.ended_at.is_none())
                .ok_or("找不到对应专注记录")?;
            session.completed = !cancel;
            session.ended_at = Some(timestamp(if cancel {
                now
            } else {
                clock.deadline.unwrap_or(now)
            }));
        }
        self.clock = None;
        Ok(())
    }
}

pub struct Tasks {
    data: Document,
    page: Page,
    filter: views::Filter,
    day: NaiveDate,
    editor: Option<views::Editor>,
    category: Category,
    settings: Settings,
    notice: String,
    timer_failed: bool,
    period: u8,
    year: i32,
}
impl Tasks {
    /// 只读取宿主的 tasks 文档；坏档交给宿主报告，不能当空库继续写入。
    pub fn load(db: &Connection) -> Result<Self, String> {
        let data: Document = store::get(db, KEY)?;
        for task in &data.tasks {
            task.validate()?;
        }
        let today = Local::now().date_naive();
        Ok(Self {
            page: data.settings.view,
            settings: data.settings.clone(),
            data,
            filter: Default::default(),
            day: today,
            editor: None,
            category: views::blank_category(),
            notice: String::new(),
            timer_failed: false,
            period: 0,
            year: today.year(),
        })
    }
    /// 编辑草稿和已保存状态分离。关联改动、成就与主记录一次写入，失败保留原快照与输入。
    fn commit(
        &mut self,
        db: &Connection,
        action: impl FnOnce(&mut Document) -> Result<String, String>,
    ) -> bool {
        let mut next = self.data.clone();
        let result = action(&mut next).and_then(|mut msg| {
            let now = Local::now();
            let badges = next.unlock(now.date_naive(), &timestamp(now.timestamp()));
            store::put(db, KEY, &next)?;
            if !badges.is_empty() {
                msg.push_str(&format!(" · 解锁：{}", badges.join("、")));
            }
            Ok(msg)
        });
        match result {
            Ok(msg) => {
                // 删除专注任务也会结束计时；旧计时的重试状态不能拦住下一次自动结算。
                if next.clock.is_none() {
                    self.timer_failed = false;
                }
                self.data = next;
                self.notice = msg;
                true
            }
            Err(e) => {
                self.notice = format!("未保存：{e}");
                false
            }
        }
    }
    /// 入口由桌面按当前页调用。离开工作区期间不持有线程，回来按绝对截止时间结算。
    pub fn ui(&mut self, ui: &mut Ui<'_>, db: &Connection, inline_tabs: bool) {
        ui.column()
            .w_fill()
            .gap(12)
            .children(|ui| self.workspace(ui, db, inline_tabs));
    }
}
