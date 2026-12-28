use super::*;
use cpui::{
    App, Context, Offscreen, Theme,
    accesskit::{Action, ActionData, ActionRequest, TreeId},
};

fn db() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    db
}
fn date(v: &str) -> NaiveDate {
    v.parse().unwrap()
}
fn sample() -> Task {
    Task {
        title: " 发布 📦 ".into(),
        description: "Checklist".into(),
        due: "2024-01-31".into(),
        category: 1,
        tags: vec!["验收".into()],
        subtasks: vec![Subtask {
            title: "核对".into(),
            done: true,
        }],
        ..Task::new()
    }
}
const NOW: &str = "2024-01-30T08:59:00";
fn payload(db: &Connection) -> String {
    db.query_row(
        "SELECT payload FROM app_documents WHERE module_key='tasks'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn isolated_restart_and_failed_batch() {
    // 显式指定 TASKS_VERIFY_DIR 时仍输出到该目录；否则本轮夹具用系统临时目录，随 tempdir 自动清理。
    let (dir, _tmp) = match std::env::var_os("TASKS_VERIFY_DIR") {
        Some(dir) => {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            (dir, None)
        }
        None => {
            let tmp = tempfile::tempdir().unwrap();
            (tmp.path().to_path_buf(), Some(tmp))
        }
    };
    let path = dir.join(format!(
        "tasks-{}-{}.db",
        std::process::id(),
        Local::now().timestamp_micros()
    ));
    std::fs::File::create_new(&path).unwrap();
    let db = Connection::open(&path).unwrap();
    store::init(&db).unwrap();
    store::put(&db, "unrelated", &42).unwrap();
    let mut app = Tasks::load(&db).unwrap();
    assert_eq!(app.data.categories.len(), 4);
    assert!(app.commit(&db, |d| {
        d.save_category(Category {
            name: "交付".into(),
            ..views::blank_category()
        })?;
        let mut t = sample();
        t.category = d.last_id;
        t.rule.cycle = Cycle::Monthly;
        t.rule.month_day = 31;
        d.save_task(t, NOW)?;
        d.generate(date("2024-02-29"), NOW)?;
        d.settings.view = Page::Board;
        d.start_clock(Some(d.tasks[0].id), 1, 1700000000)?;
        d.clock.as_mut().unwrap().toggle(1700000020);
        Ok("已写入".into())
    }));
    drop(app);
    drop(db);
    let db = Connection::open(&path).unwrap();
    let mut app = Tasks::load(&db).unwrap();
    assert!(app.page == Page::Board);
    assert_eq!(app.data.clock.as_ref().unwrap().left(1900000000), 40);
    let t = &app.data.tasks[0];
    let id = t.id;
    let cat = t.category;
    assert_eq!(app.data.category(cat).unwrap().name, "交付");
    assert_eq!(t.title, "发布 📦");
    assert!(t.subtasks[0].done);
    let before = payload(&db);
    let raw: serde_json::Value = serde_json::from_str(&before).unwrap();
    assert_eq!(raw["tasks"][0]["generated"], 2);
    assert_eq!(raw["tasks"][1]["due"], "2024-02-29");
    assert_eq!(raw["tasks"][2]["due"], "2024-03-31");
    assert_eq!(raw["tasks"][1]["parent"], id);
    assert_eq!(raw["tasks"][1]["subtasks"], serde_json::json!([]));
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    assert!(!app.commit(&db, |d| {
        d.delete_category(cat);
        d.delete_task(id);
        Ok(String::new())
    }));
    assert_eq!(before, payload(&db));
    assert_eq!(serde_json::to_string(&app.data).unwrap(), before);
    assert_eq!(store::get::<i32>(&db, "unrelated").unwrap(), 42);
    println!(
        "重启记录 {:?}：3 项，2 次生成，暂停余 40 秒；{}；原 payload 与内存逐字节一致",
        path, app.notice
    );
}
#[test]
fn status_filter_edit_and_associations() {
    let mut d = Document::default();
    let mut t = sample();
    t.set_status(Status::Completed, NOW);
    d.save_task(t, NOW).unwrap();
    let mut f = views::Filter::default();
    f.query = "CHECK".into();
    f.status = Some(Status::Completed);
    f.category = Some(1);
    f.priority = Some(2);
    f.quadrant = Some(0);
    f.tag = "验收".into();
    assert!(f.matches(&d.tasks[0], "2024-02-01"));
    f.tag = "验".into();
    assert!(!f.matches(&d.tasks[0], "2024-02-01"));
    let mut t = d.tasks[0].clone();
    let id = t.id;
    t.title = "修改".into();
    d.save_task(t, "2024-02-01T10:00:00").unwrap();
    assert_eq!(d.tasks[0].completed_at.as_deref(), Some(NOW));
    d.tasks[0].set_status(Status::NotStarted, NOW);
    assert!(d.tasks[0].completed_at.is_none());
    d.delete_category(1);
    assert_eq!(d.tasks[0].category, 0);
    d.start_clock(Some(id), 25, 1700000000).unwrap();
    d.delete_task(id);
    assert!(d.clock.is_none() && d.sessions.is_empty() && d.tasks.is_empty());
}
#[test]
fn recurrence_boundaries_and_no_duplicate() {
    let mut r = Rule {
        cycle: Cycle::Yearly,
        ..Default::default()
    };
    assert_eq!(r.next(date("2024-02-29")), Some(date("2025-02-28")));
    r.cycle = Cycle::Weekly;
    r.weekdays[0] = true;
    r.weekdays[2] = true;
    assert_eq!(r.next(date("2024-01-01")), Some(date("2024-01-03")));
    let mut t = sample();
    t.rule = Rule {
        cycle: Cycle::Daily,
        end: End::Count,
        count: 2,
        ..Default::default()
    };
    let mut d = Document::default();
    d.save_task(t, NOW).unwrap();
    assert_eq!(d.generate(date("2024-03-01"), NOW).unwrap(), 2);
    assert_eq!(d.generate(date("2024-03-01"), NOW).unwrap(), 0);
    assert_eq!(d.tasks[0].due, "2024-02-02");
    d.tasks[0].rule.end = End::Date;
    d.tasks[0].rule.until = "2024-03-01".into();
    d.tasks[0].due = "2024-01-31".into();
    assert_eq!(d.generate(date("2024-02-01"), NOW).unwrap(), 0);
    d.tasks[0].due = "2024-03-01".into();
    assert_eq!(d.generate(date("2024-03-01"), NOW).unwrap(), 0);
}
#[test]
fn paused_cancelled_and_completed_focus() {
    let mut d = Document::default();
    d.save_task(sample(), NOW).unwrap();
    let id = d.tasks[0].id;
    let at = 1700000000;
    d.start_clock(Some(id), 1, at).unwrap();
    assert!(d.start_clock(Some(id), 1, at).is_err());
    d.clock.as_mut().unwrap().toggle(at + 10);
    assert_eq!(d.clock.as_ref().unwrap().left(at + 120), 50);
    d.clock.as_mut().unwrap().toggle(at + 120);
    assert!(d.stop_clock(at + 169, false).is_err());
    d.stop_clock(at + 170, false).unwrap();
    assert!(d.stop_clock(at + 171, false).is_err());
    d.start_clock(Some(id), 25, at + 172).unwrap();
    d.stop_clock(at + 175, true).unwrap();
    assert!(d.sessions[0].completed);
    assert!(!d.sessions[1].completed);
    assert!(d.sessions[1].ended_at.is_some());
    assert!(
        d.summary("2023-11-14", "2023-11-16")
            .contains("专注 1 次 · 1 分钟")
    );
    let result = d.summary("2024-01-31", "2024-01-31");
    assert!(result.contains("创建 0 项") && result.contains("发布 📦"));
}
#[test]
fn achievements_keep_unlock_on_reopen() {
    let db = db();
    let mut tasks = Tasks::load(&db).unwrap();
    assert!(tasks.commit(&db, |d| {
        for i in 0..10 {
            let mut t = sample();
            t.status = Status::Completed;
            d.save_task(
                t,
                &format!(
                    "2024-01-0{}T{}:00:00",
                    1 + i % 3,
                    if i < 5 { "08" } else { "22" }
                ),
            )?;
        }
        Ok(String::new())
    }));
    assert_eq!(tasks.data.progress(date("2024-01-04")), [10, 0, 3, 5, 5]);
    assert_eq!(tasks.data.progress(date("2024-01-05"))[2], 0);
    assert!(tasks.commit(&db, |d| {
        d.tasks[0].set_status(Status::NotStarted, NOW);
        Ok(String::new())
    }));
    let data = Tasks::load(&db).unwrap().data;
    for name in ["初出茅庐", "早起新秀", "夜行新手"] {
        assert!(data.unlocked.contains_key(name));
    }
}
#[test]
fn bad_document_is_not_overwritten() {
    let db = db();
    db.execute("INSERT INTO app_documents VALUES('tasks','{bad')", [])
        .unwrap();
    assert!(Tasks::load(&db).is_err());
    assert_eq!(payload(&db), "{bad");
}

struct Screen {
    app: Tasks,
    db: Connection,
}
impl App for Screen {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column().w(760).children(|ui| self.app.ui(ui, &self.db, true));
    }
}
#[test]
fn overnight_focus_retry_after_restart_counts_once_on_start_day() {
    let db = db();
    let at = Local.with_ymd_and_hms(2024, 2, 29, 23, 59, 30).unwrap().timestamp();
    let mut app = Tasks::load(&db).unwrap();
    assert!(app.commit(&db, |d| {
        d.save_task(sample(), NOW)?;
        d.start_clock(Some(d.tasks[0].id), 1, at)?;
        Ok(String::new())
    }));
    let mut screen = Screen { app: Tasks::load(&db).unwrap(), db };
    let mut ctx = Context::new(Theme::light());
    let mut surface = Offscreen::new(760., 1300., 1.).unwrap();
    screen.db.execute_batch("PRAGMA query_only=ON").unwrap();
    ctx.frame(&mut surface, &mut screen);
    ctx.frame(&mut surface, &mut screen);
    assert!(!Tasks::load(&screen.db).unwrap().data.sessions[0].completed);
    let button = ctx.accessibility().nodes.into_iter()
        .find(|(_, n)| n.label() == Some("重试结束计时") && n.supports_action(Action::Click))
        .expect("自动结算失败后可手动重试").0;
    screen.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click, target_tree: TreeId::ROOT, target_node: button, data: None,
    }));
    ctx.frame(&mut surface, &mut screen);
    ctx.frame(&mut surface, &mut screen);
    let data = Tasks::load(&screen.db).unwrap().data;
    assert!(data.clock.is_none());
    assert_eq!(data.sessions.len(), 1);
    assert_eq!(data.sessions[0].ended_at.as_deref(), Some("2024-03-01T00:00:30"));
    assert!(data.summary("2024-02-29", "2024-02-29").contains("专注 1 次 · 1 分钟"));
    assert!(data.summary("2024-03-01", "2024-03-01").contains("专注 0 次 · 0 分钟"));
}

#[test]
fn offscreen_delete_after_failed_settlement_does_not_block_next_clock() {
    let db = db();
    let mut app = Tasks::load(&db).unwrap();
    let at = 1_700_000_000;
    assert!(app.commit(&db, |d| {
        d.save_task(sample(), NOW)?;
        d.start_clock(Some(d.tasks[0].id), 1, at)?;
        Ok(String::new())
    }));
    // 重启时已过截止时间；只读库使首帧自动结算真实失败。
    let mut screen = Screen {
        app: Tasks::load(&db).unwrap(),
        db,
    };
    let mut ctx = Context::new(Theme::light());
    let mut surface = Offscreen::new(760., 1300., 1.).unwrap();
    screen.db.execute_batch("PRAGMA query_only=ON").unwrap();
    ctx.frame(&mut surface, &mut screen);
    assert!(screen.app.timer_failed && screen.app.data.clock.is_some());
    screen.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    assert!(screen.app.commit(&screen.db, |d| {
        d.delete_task(d.tasks[0].id);
        Ok(String::new())
    }));
    assert!(screen.app.commit(&screen.db, |d| {
        d.save_task(sample(), NOW)?;
        d.start_clock(Some(d.tasks[0].id), 1, at + 120)?;
        Ok(String::new())
    }));
    ctx.frame(&mut surface, &mut screen);
    let data = Tasks::load(&screen.db).unwrap().data;
    assert!(data.clock.is_none(), "新计时到期后仍未自动结算");
    assert_eq!(data.sessions.len(), 1);
    assert!(data.sessions[0].completed);
    assert_eq!(data.sessions[0].ended_at, Some(timestamp(at + 180)));
}
#[test]
fn offscreen_entry_save_failure_retry_and_delete() {
    let db = db();
    let mut screen = Screen {
        app: Tasks::load(&db).unwrap(),
        db,
    };
    let mut theme = Theme::light();
    theme.motion = 0.;
    let mut ctx = Context::new(theme);
    let mut surface = Offscreen::new(760., 1300., 1.).unwrap();
    let mut act = |screen: &mut Screen, label: &str, text: Option<&str>| {
        for _ in 0..2 {
            ctx.frame(&mut surface, screen);
        }
        let tree = ctx.accessibility();
        let (action, data) = match text {
            Some(value) => (Action::SetValue, Some(ActionData::Value(value.into()))),
            None => (Action::Click, None),
        };
        let target = tree
            .nodes
            .iter()
            .find(|(_, n)| {
                n.supports_action(action)
                    && [n.label(), n.value(), n.placeholder()].contains(&Some(label))
            })
            .unwrap_or_else(|| {
                panic!(
                    "找不到控件：{label}，当前节点：{:?}",
                    tree.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label().or(n.value()).or(n.placeholder()))
                        .collect::<Vec<_>>()
                )
            });
        assert!(ctx.accessibility_action(ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node: target.0,
            data
        }));
        for _ in 0..2 {
            ctx.frame(&mut surface, screen);
        }
    };
    act(&mut screen, "新建任务", None);
    act(&mut screen, "任务标题", Some("中文验收 📦"));
    act(&mut screen, "添加子任务", None);
    act(&mut screen, "子任务标题", Some("　子项  "));
    screen.db.execute_batch("PRAGMA query_only=ON").unwrap();
    act(&mut screen, "保存任务", None);
    assert!(screen.app.data.tasks.is_empty());
    assert_eq!(
        screen.app.editor.as_ref().unwrap().task.title,
        "中文验收 📦"
    );
    assert!(screen.app.notice.contains("未保存"));
    screen.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    act(&mut screen, "保存任务", None);
    let saved = Tasks::load(&screen.db).unwrap();
    assert_eq!(saved.data.tasks[0].subtasks[0].title, "子项");
    act(&mut screen, "完成 中文验收 📦", None);
    let saved = Tasks::load(&screen.db).unwrap();
    let task = &saved.data.tasks[0];
    assert_eq!(task.status, Status::Completed);
    assert!(task.completed_at.is_some() && !task.subtasks[0].done);
    act(&mut screen, "完成 中文验收 📦", None);
    let saved = Tasks::load(&screen.db).unwrap();
    assert_eq!(saved.data.tasks[0].status, Status::NotStarted);
    assert!(saved.data.tasks[0].completed_at.is_none());
    for label in [
        "看板",
        "日历",
        "四象限",
        "今日",
        "番茄钟",
        "统计",
        "成就",
        "设置",
        "列表",
    ] {
        act(&mut screen, label, None);
    }
    act(&mut screen, "编辑", None);
    act(&mut screen, "删除任务", None);
    assert_eq!(Tasks::load(&screen.db).unwrap().data.tasks.len(), 1);
    act(&mut screen, "保留任务", None);
    assert_eq!(Tasks::load(&screen.db).unwrap().data.tasks.len(), 1);
    act(&mut screen, "删除任务", None);
    act(&mut screen, "确认删除任务", None);
    assert!(Tasks::load(&screen.db).unwrap().data.tasks.is_empty());
}
