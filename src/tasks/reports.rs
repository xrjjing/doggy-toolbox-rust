use super::*;
use std::time::Duration;

// 成就按五条独立进度线计算，已解锁的时间戳不因撤销完成而消失。
const BADGES: [(&str, &[(usize, &str)]); 5] = [
    (
        "完成任务",
        &[
            (10, "初出茅庐"),
            (50, "小有成就"),
            (100, "任务达人"),
            (500, "效率之王"),
        ],
    ),
    (
        "完成番茄钟",
        &[
            (10, "专注新手"),
            (50, "专注达人"),
            (100, "专注大师"),
            (500, "时间掌控者"),
        ],
    ),
    (
        "连续完成天数",
        &[
            (3, "三日坚持"),
            (7, "一周达人"),
            (14, "两周坚持"),
            (30, "月度冠军"),
        ],
    ),
    (
        "9 点前完成",
        &[(5, "早起新秀"), (20, "晨光达人"), (50, "早起鸟儿")],
    ),
    (
        "22 点起完成",
        &[(5, "夜行新手"), (20, "夜间达人"), (50, "夜猫子")],
    ),
];
impl Document {
    pub(super) fn progress(&self, today: NaiveDate) -> [usize; 5] {
        let mut days = BTreeSet::new();
        let (mut done, mut early, mut night) = (0, 0, 0);
        for t in &self.tasks {
            if let Some(at) = &t.completed_at {
                done += 1;
                if let Some(date) = at.get(..10) {
                    days.insert(date);
                }
                if let Some(hour) = at.get(11..13) {
                    early += usize::from(hour < "09");
                    night += usize::from(hour >= "22");
                }
            }
        }
        let mut day = today;
        if !days.contains(day.to_string().as_str()) {
            day = day - Days::new(1);
        }
        let mut streak = 0;
        while days.contains(day.to_string().as_str()) {
            streak += 1;
            day = day - Days::new(1);
        }
        [
            done,
            self.sessions.iter().filter(|s| s.completed).count(),
            streak,
            early,
            night,
        ]
    }
    pub(super) fn unlock(&mut self, today: NaiveDate, now: &str) -> Vec<&'static str> {
        let mut names = vec![];
        for ((_, items), value) in BADGES.into_iter().zip(self.progress(today)) {
            for &(target, name) in items {
                if value >= target && !self.unlocked.contains_key(name) {
                    self.unlocked.insert(name.into(), now.into());
                    names.push(name);
                }
            }
        }
        names
    }
    // 原版 get_stats 按创建日，工作总结明细按截止日，番茄归入开始日。三者不能混算。
    pub(super) fn summary(&self, start: &str, end: &str) -> String {
        let within = |v: &str| v.get(..10).is_some_and(|date| start <= date && date <= end);
        let mut total = 0;
        let mut done = 0;
        let mut doing = 0;
        let mut details = String::new();
        for t in &self.tasks {
            if within(&t.created_at) {
                total += 1;
                done += usize::from(t.status == Status::Completed);
                doing += usize::from(t.status == Status::InProgress);
            }
            if within(&t.due) {
                let status = match t.status {
                    Status::Completed => "已完成",
                    Status::InProgress => "进行中",
                    Status::NotStarted => "未开始",
                };
                details.push_str(&format!("\n{}  [{status}] {}", t.due, t.title));
            }
        }
        let mut count = 0;
        let mut minutes = 0;
        for s in &self.sessions {
            if s.completed && within(&s.started_at) {
                count += 1;
                minutes += s.minutes;
            }
        }
        let rate = done as f64 * 100.0 / total.max(1) as f64;
        format!(
            "工作总结  {start} 至 {end}\n创建 {total} 项 · 已完成 {done} · 进行中 {doing} · 未开始 {} · 完成率 {rate:.1}%\n专注 {count} 次 · {minutes} 分钟\n到期任务：{}",
            total - done - doing,
            if details.is_empty() { "无" } else { &details }
        )
    }
}
impl Tasks {
    pub(super) fn clock_bar(&mut self, ui: &mut Ui<'_>, db: &Connection, now: i64) {
        let Some(clock) = self.data.clock.as_ref() else {
            return;
        };
        let left = clock.left(now);
        if left == 0 {
            // 自动写入失败时停在可重试状态，避免 CPUI 每帧重复提交。
            if !self.timer_failed || ui.button("重试结束计时").primary().clicked() {
                self.timer_failed = !self.commit(db, |d| {
                    d.stop_clock(now, false)?;
                    Ok("计时结束".into())
                });
            }
            return;
        }
        let title = clock
            .task
            .and_then(|id| self.data.task(id))
            .map_or("休息", |t| t.title.as_str());
        let running = clock.deadline.is_some();
        if running {
            ui.request_repaint_after(Duration::from_secs(1));
        }
        let mut change = None;
        let t = ui.theme();
        // 运行中的番茄钟作为顶部紧凑状态面板呈现，不打断当前视图。
        ui.row()
            .w_fill()
            .px(14)
            .py(10)
            .gap(8)
            .items_center()
            .flex_wrap()
            .rounded(t.radius_lg)
            .bg_surface()
            .border(1, t.accent.alpha(0.35))
            .children(|ui| {
                ui.text(format!("{:02}:{:02}", left / 60, left % 60))
                    .font_semibold()
                    .text_color(t.accent);
                ui.text(title).truncate().w_fill().font_semibold();
                if ui
                    .button(if running { "暂停" } else { "继续" })
                    .primary()
                    .small()
                    .clicked()
                {
                    change = Some("切换");
                }
                if ui.button("重置").small().outline().clicked() {
                    change = Some("重置");
                }
                if ui.button("取消计时").small().ghost().clicked() {
                    change = Some("取消");
                }
            });
        if let Some(action) = change {
            self.commit(db, |d| {
                let clock = d.clock.as_mut().ok_or("计时已结束")?;
                match action {
                    "重置" => clock.reset(),
                    "切换" => clock.toggle(now),
                    _ => d.stop_clock(now, true)?,
                }
                Ok("计时已更新".into())
            });
        }
    }
    pub(super) fn focus(&mut self, ui: &mut Ui<'_>, db: &Connection, now: i64) {
        let idle = self.data.clock.is_none();
        let settings = self.data.settings.clone();
        // 番茄钟页分为「快速休息与待选任务」面板与「专注记录」面板。
        let mut rest_minutes = None;
        let mut chosen = None;
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .gap(8)
                .items_center()
                .flex_wrap()
                .children(|ui| {
                    ui.text(format!("每次专注 {} 分钟", settings.work))
                        .font_semibold();
                    ui.spacer();
                    for (label, minutes) in
                        [("短休息", settings.rest), ("长休息", settings.long_rest)]
                    {
                        if ui
                            .button(format!("{label} {minutes} 分钟"))
                            .disabled(!idle)
                            .small()
                            .outline()
                            .clicked()
                        {
                            rest_minutes = Some(minutes);
                        }
                    }
                });
            if idle {
                ui.separator();
                ui.text("选择未完成任务开始专注").text_sm().muted();
                let open_tasks: Vec<_> = self
                    .data
                    .tasks
                    .iter()
                    .filter(|t| t.status != Status::Completed)
                    .collect();
                if open_tasks.is_empty() {
                    ui.text("暂无未完成任务").text_sm().muted();
                }
                for (idx, t) in open_tasks.into_iter().enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text(&t.title).truncate().w_fill();
                        if ui.button("开始专注").small().outline().clicked() {
                            chosen = Some(t.id);
                        }
                    });
                }
            }
        });
        if let Some(minutes) = rest_minutes {
            self.commit(db, |d| {
                d.start_clock(None, minutes, now)?;
                Ok("休息已开始".into())
            });
        } else if let Some(id) = chosen {
            self.commit(db, |d| {
                d.start_clock(Some(id), settings.work, now)?;
                Ok("专注已开始".into())
            });
        }
        crate::desktop::panel(ui).children(|ui| {
            ui.text("专注记录").font_semibold();
            if self.data.sessions.is_empty() {
                ui.text("暂无记录").text_sm().muted();
            }
            for (idx, s) in self.data.sessions.iter().rev().enumerate() {
                if idx > 0 {
                    ui.separator();
                }
                let state = if s.completed {
                    "完成"
                } else if s.ended_at.is_some() {
                    "取消"
                } else {
                    "计时中"
                };
                let title = self.data.task(s.task).map_or("", |t| t.title.as_str());
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(if title.is_empty() { "未关联任务" } else { title })
                        .truncate()
                        .w_fill();
                    ui.text(format!(
                        "{} · {} 分钟 · {state}",
                        s.started_at.replace('T', " "),
                        s.minutes
                    ))
                    .text_sm()
                    .muted();
                });
            }
        });
    }
    pub(super) fn report(&mut self, ui: &mut Ui<'_>, today: NaiveDate) {
        // 统计页分为「周期工作总结」「分类与年度热力图」「近 30 天与近 12 周趋势」面板。
        let monday = today - Days::new(today.weekday().num_days_from_monday().into());
        let start = match self.period {
            1 => monday,
            2 => today.with_day(1).unwrap(),
            _ => today,
        };
        let summary = self.data.summary(&start.to_string(), &today.to_string());
        let mut copy_clicked = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    ui.segmented(&mut self.period)
                        .aria_label("统计周期")
                        .children(|g| {
                            g.item(0, "今日");
                            g.item(1, "本周");
                            g.item(2, "本月");
                        });
                    ui.spacer();
                    if ui.button("复制工作总结").small().outline().clicked() {
                        copy_clicked = true;
                    }
                });
            ui.separator();
            ui.text(&summary).w_fill();
        });
        if copy_clicked {
            ui.copy_text(&summary);
            self.notice = "工作总结已复制".into();
        }
        let mut days = BTreeMap::new();
        let mut categories = BTreeMap::new();
        for s in self.data.sessions.iter().filter(|s| s.completed) {
            if let Some(date) = s.started_at.get(..10) {
                let entry = days.entry(date).or_insert((0u32, 0u32));
                entry.0 += 1;
                entry.1 += s.minutes;
            }
            if let Some(t) = self.data.task(s.task) {
                *categories.entry(t.category).or_insert(0u32) += 1;
            }
        }
        let mut totals = categories.into_iter().collect::<Vec<_>>();
        totals.sort_by_key(|t| std::cmp::Reverse(t.1));
        crate::desktop::panel(ui).children(|ui| {
            ui.text("分类专注 · 全部记录").font_semibold();
            if totals.is_empty() {
                ui.text("暂无专注统计").text_sm().muted();
            } else {
                for (idx, (id, n)) in totals.into_iter().enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    let name = self
                        .data
                        .category(id)
                        .map_or_else(|| "未分类".into(), Category::label);
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.text(name).w_fill();
                        ui.text(format!("{n} 次")).text_sm().muted();
                    });
                }
            }
            ui.separator();
            ui.row()
                .w_fill()
                .gap(8)
                .items_center()
                .flex_wrap()
                .children(|ui| {
                    ui.text("年度专注热力图").font_semibold();
                    ui.spacer();
                    ui.number_input(&mut self.year, 1..=9999).w(118);
                });
            let first = NaiveDate::from_ymd_opt(self.year, 1, 1).unwrap();
            let anchor = first - Days::new(first.weekday().num_days_from_monday().into());
            let theme = ui.theme();
            let (blank, accent) = (theme.muted, theme.accent);
            ui.column().w_fill().gap(2).children(|ui| {
                for weekday in 0..7 {
                    ui.row().w_fill().gap(2).children(|ui| {
                        for week in 0..54 {
                            let d = anchor + Days::new(week * 7 + weekday);
                            let n = days.get(d.to_string().as_str()).map_or(0, |v| v.0);
                            let color = if d.year() != self.year {
                                blank.alpha(0.)
                            } else if n == 0 {
                                blank
                            } else {
                                accent.alpha((0.25 + n as f32 * 0.15).min(1.))
                            };
                            ui.column()
                                .h(10)
                                .w_fill()
                                .rounded_sm()
                                .bg(color)
                                .children(|_| {});
                        }
                    });
                }
            });
            ui.text("从左到右按周排列，颜色越深，完成次数越多。")
                .text_sm()
                .muted();
        });
        for (title, points, width, last) in
            [("近 30 天", 30, 1, today), ("近 12 周", 12, 7, monday)]
        {
            crate::desktop::panel(ui).children(|ui| {
                ui.text(title).font_semibold();
                let series = (0..points)
                    .map(|i| {
                        let date = last - Days::new(i * width);
                        let (mut count, mut minutes) = (0, 0);
                        for j in 0..width {
                            if let Some((n, m)) =
                                days.get((date + Days::new(j)).to_string().as_str())
                            {
                                count += n;
                                minutes += m;
                            }
                        }
                        (date, count, minutes)
                    })
                    .collect::<Vec<_>>();
                let max = series.iter().map(|t| t.1).max().unwrap_or(0u32).max(1);
                for (date, n, m) in series {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(date).text_sm().muted().w(84);
                        ui.progress(n as f64 / max as f64).w_fill();
                        ui.text(format!("{n} 次 / {m} 分钟")).text_sm().muted();
                    });
                }
            });
        }
    }
    pub(super) fn badges(&self, ui: &mut Ui<'_>, today: NaiveDate) {
        let progress = self.data.progress(today);
        crate::desktop::panel(ui).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text(format!("已解锁 {}/18", self.data.unlocked.len()))
                    .font_semibold();
                ui.spacer();
                ui.text(format!("连续完成 {} 天", progress[2]))
                    .text_sm()
                    .muted();
            });
        });
        for ((category, items), value) in BADGES.into_iter().zip(progress) {
            crate::desktop::panel(ui).children(|ui| {
                ui.text(category).font_semibold();
                for (idx, &(target, name)) in items.iter().enumerate() {
                    if idx > 0 {
                        ui.separator();
                    }
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.text(name).w(96);
                        ui.progress((value as f64 / target as f64).min(1.))
                            .w_fill();
                        ui.text(format!("{value}/{target}")).text_sm().muted();
                        if let Some(at) = self.data.unlocked.get(name) {
                            let accent = ui.theme().accent;
                            ui.text(format!("已解锁 {}", at.replace('T', " ")))
                                .text_sm()
                                .text_color(accent);
                        }
                    });
                }
            });
        }
    }
}
