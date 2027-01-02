use super::*;
use chrono::{Datelike, Days, Months};
use std::{fs::OpenOptions, io::Write, path::Path};

#[derive(Default)]
pub(super) struct Report {
    start: String,
    end: String,
    query: String,
    kind: u8,
    path: String,
    pub offset: usize,
    period: u8,
    anchor: String,
}
#[derive(Default, Copy, Clone)]
struct Totals {
    income: i128,
    expense: i128,
}
impl Totals {
    fn add(&mut self, r: &Record) {
        if r.income {
            self.income += i128::from(r.amount);
        } else {
            self.expense += i128::from(r.amount);
        }
    }
    fn display(self) -> String {
        format!(
            "收入 {}　支出 {}　结余 {}",
            money(self.income),
            money(self.expense),
            money(self.income - self.expense)
        )
    }
}
const RECENT_LIMIT: usize = 5;
fn csv_cell(s: &str) -> String {
    let prefix = if s.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{prefix}{}\"", s.replace('"', "\"\""))
}
fn save_csv(path: &str, body: &str) -> Result<(), String> {
    let path = Path::new(path.trim());
    if !path.is_absolute() || path.extension().is_none_or(|s| s != "csv") {
        return Err("请填写以 .csv 结尾的完整路径".into());
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    file.write_all(body.as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}
impl Data {
    /// 流水倒序键：日期、时间、原始下标降序，排序与最近五笔共用一套规则。
    fn record_key(&self, i: usize) -> (&str, &str, usize) {
        let r = &self.records[i];
        (r.date.as_str(), r.time.as_str(), i)
    }
    /// 按 `record_key` 倒序在固定大小缓冲中保留最近记录索引，不整表排序。
    fn keep_recent(&self, recent: &mut Vec<usize>, i: usize) {
        let cur = self.record_key(i);
        if recent.len() == RECENT_LIMIT && cur <= self.record_key(recent[RECENT_LIMIT - 1]) {
            return;
        }
        let pos = recent
            .iter()
            .position(|&j| self.record_key(j) < cur)
            .unwrap_or(recent.len());
        if recent.len() == RECENT_LIMIT {
            recent.pop();
        }
        recent.insert(pos, i);
    }
    fn sorted(&self, book: &str, report: &Report) -> Result<Vec<usize>, String> {
        let (start, end) = (report.start.trim(), report.end.trim());
        if !start.is_empty() {
            date(start)?;
        }
        if !end.is_empty() {
            date(end)?;
            if start > end {
                return Err("开始日期晚于结束日期".into());
            }
        }
        let q = report.query.trim().to_lowercase();
        let mut rows: Vec<_> = self
            .records
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.book == book
                    && (report.kind == 0 || r.income == (report.kind == 2))
                    && r.date.as_str() >= start
                    && (end.is_empty() || r.date.as_str() <= end)
                    && (q.is_empty()
                        || [&r.category, &r.account, &r.note]
                            .into_iter()
                            .chain(&r.tags)
                            .any(|s| s.to_lowercase().contains(&q)))
            })
            .map(|(i, _)| i)
            .collect();
        rows.sort_unstable_by_key(|&i| std::cmp::Reverse(self.record_key(i)));
        Ok(rows)
    }
    fn details_csv(&self, ids: &[usize]) -> String {
        let mut s = String::from("日期,时间,类型,分类,金额,备注,账户\r\n");
        for &i in ids {
            let r = &self.records[i];
            s.push_str(&format!(
                "{},{},{},{},{},{},{}\r\n",
                r.date,
                r.time,
                r.kind(),
                csv_cell(&r.category),
                money(r.amount),
                csv_cell(&r.note),
                csv_cell(&r.account)
            ));
        }
        s
    }
}
/// 在单个面板内展示三项同排统计指标（如收入/支出/结余、资产/负债/净资产）。
fn metric_strip(ui: &mut Ui<'_>, items: &[(&str, String)]) {
    let cols = if ui.window_size().0 < 640. {
        1
    } else {
        items.len() as u32
    };
    ui.grid_cols(cols).w_fill().gap(10).children(|ui| {
        let t = ui.theme();
        for (label, value) in items {
            ui.column()
                .w_fill()
                .px(12)
                .py(9)
                .rounded(t.radius)
                .bg(t.muted)
                .gap(2)
                .children(|ui| {
                    ui.text(*label).text_sm().muted();
                    ui.text(value).font_semibold().text_size(16);
                });
        }
    });
}

impl Ledger {
    pub(super) fn assets(&self, ui: &mut Ui<'_>) {
        let (mut total, mut debt) = (0i128, 0i128);
        for a in self.data.accounts.values() {
            if a.kind == "信用卡" {
                debt -= i128::from(a.balance.min(0));
            } else {
                total += i128::from(a.balance);
            }
        }
        crate::desktop::panel(ui).children(|ui| {
            ui.text("全部账户资产").text_sm().font_semibold().muted();
            metric_strip(
                ui,
                &[
                    ("总资产", format!("¥{}", money(total))),
                    ("信用负债", format!("¥{}", money(debt))),
                    ("净资产", format!("¥{}", money(total - debt))),
                ],
            );
        });
    }
    pub(super) fn overview(&mut self, ui: &mut Ui<'_>) {
        let today = Local::now().date_naive().to_string();
        let mut sum = Totals::default();
        let mut recent: Vec<usize> = Vec::with_capacity(RECENT_LIMIT);
        for (i, r) in self.data.records.iter().enumerate() {
            if r.book != self.book {
                continue;
            }
            if r.date[..7] == today[..7] {
                sum.add(r);
            }
            self.data.keep_recent(&mut recent, i);
        }
        // 收支概览面板：本月三项指标 + 资产概览 + 预算进度（用细分隔线串联，不叠卡）。
        crate::desktop::panel(ui).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("本月收支").font_semibold();
                ui.text(&today[..7]).text_sm().muted();
                ui.spacer();
                if ui.button("新增收支").primary().small().clicked() {
                    self.page = 1;
                    self.entry = Entry::default();
                    self.notice.clear();
                }
            });
            metric_strip(
                ui,
                &[
                    ("收入", format!("¥{}", money(sum.income))),
                    ("支出", format!("¥{}", money(sum.expense))),
                    ("结余", format!("¥{}", money(sum.income - sum.expense))),
                ],
            );
            let budgets: Vec<_> = self
                .data
                .budgets
                .iter()
                .filter(|b| b.book == self.book)
                .collect();
            if !budgets.is_empty() {
                ui.separator();
                ui.text("预算进度").text_sm().font_semibold().muted();
                for b in budgets {
                    let used = b.used(&self.data.records, &today);
                    let ratio = if b.amount > 0 {
                        (used as f64 / b.amount as f64).clamp(0., 1.)
                    } else {
                        0.
                    };
                    let warn = b.warning(used);
                    ui.column().w_fill().gap(4).children(|ui| {
                        ui.row().w_fill().items_center().gap(8).children(|ui| {
                            ui.text(&b.name).font_semibold().truncate().w_fill();
                            ui.text(format!("{} / {}", money(used), money(b.amount)))
                                .text_sm();
                            if !warn.is_empty() {
                                let danger = ui.theme().danger;
                                ui.text(warn).text_sm().text_color(danger);
                            }
                        });
                        ui.progress(ratio).w_fill();
                    });
                }
            }
        });
        self.assets(ui);
        // 最近五笔明细独立成板，行间细分隔线区分。
        crate::desktop::panel(ui).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("最近五笔").font_semibold();
                ui.spacer();
                if !recent.is_empty() && ui.button("全部账单").ghost().small().clicked() {
                    self.page = 2;
                    self.notice.clear();
                }
            });
            self.list_rows(ui, &recent);
        });
    }
    /// 在面板内部渲染流水明细行，左列分类/日期/备注，右列金额与编辑入口，行间用细分隔线区隔。
    fn list_rows(&mut self, ui: &mut Ui<'_>, ids: &[usize]) {
        if ids.is_empty() {
            ui.text("暂无符合条件的记录").text_sm().muted();
            return;
        }
        let mut edit_id = None;
        for (pos, &i) in ids.iter().enumerate() {
            if pos > 0 {
                ui.separator();
            }
            let r = &self.data.records[i];
            let clicked = ui.key(i, |ui| {
                ui.row().w_fill().gap(10).items_center().children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.row().w_fill().gap(6).items_center().flex_wrap().children(|ui| {
                            ui.text(&r.category).font_semibold();
                            ui.text(&r.account).text_sm().muted();
                            ui.text(format!("{} {}", r.date, r.time)).text_sm().muted();
                        });
                        if !r.note.is_empty() || !r.tags.is_empty() {
                            let mut sub = Vec::new();
                            if !r.note.is_empty() {
                                sub.push(r.note.as_str());
                            }
                            let tags = r.tags.join(" · ");
                            if !tags.is_empty() {
                                sub.push(tags.as_str());
                            }
                            ui.text(sub.join("  ")).text_sm().muted().truncate().w_fill();
                        }
                    });
                    let amt = money(r.signed());
                    let text = if r.income {
                        format!("+¥{amt}")
                    } else {
                        format!("¥{amt}")
                    };
                    if r.income {
                        let accent = ui.theme().accent;
                        ui.text(text).font_semibold().text_color(accent);
                    } else {
                        ui.text(text).font_semibold();
                    }
                    ui.button("编辑").small().ghost().clicked()
                })
            });
            if clicked {
                edit_id = Some(i);
            }
        }
        if let Some(i) = edit_id {
            self.edit(i);
        }
    }
    fn export(&mut self, ui: &mut Ui<'_>, annual: bool, body: impl FnOnce(&Self) -> String) {
        ui.row()
            .w_fill()
            .items_center()
            .flex_wrap()
            .gap(8)
            .children(|ui| {
                ui.text_input(&mut self.report.path)
                    .placeholder("新文件完整路径，以 .csv 结尾")
                    .w_fill();
                if ui
                    .button(if annual {
                        "导出年度汇总"
                    } else {
                        "导出明细"
                    })
                    .outline()
                    .clicked()
                {
                    self.notice = save_csv(&self.report.path, &body(self))
                        .map(|_| "CSV 已新建".into())
                        .unwrap_or_else(|e| format!("导出失败：{e}"));
                }
            });
    }
    pub(super) fn records(&mut self, ui: &mut Ui<'_>) {
        // 账单页分为「筛选与导出」面板与「汇总及明细」面板。
        let mut changed = false;
        crate::desktop::panel(ui).children(|ui| {
            let f = &mut self.report;
            ui.row().w_fill().flex_wrap().gap(8).items_center().children(|ui| {
                let a = ui
                    .text_input(&mut f.start)
                    .placeholder("开始 YYYY-MM-DD")
                    .w(146)
                    .changed();
                let b = ui
                    .text_input(&mut f.end)
                    .placeholder("结束 YYYY-MM-DD")
                    .w(146)
                    .changed();
                let c = ui
                    .select(&mut f.kind, &[(0, "全部"), (1, "支出"), (2, "收入")])
                    .w(94)
                    .changed();
                let d = ui
                    .text_input(&mut f.query)
                    .placeholder("分类、账户、备注或标签")
                    .w_fill()
                    .changed();
                if a || b || c || d {
                    changed = true;
                }
            });
        });
        if changed {
            self.report.offset = 0;
        }
        let rows = match self.data.sorted(&self.book, &self.report) {
            Ok(rows) => rows,
            Err(e) => {
                let danger = ui.theme().danger;
                crate::desktop::panel(ui).children(|ui| {
                    ui.text(e).text_color(danger);
                });
                return;
            }
        };
        let mut sum = Totals::default();
        for &i in &rows {
            sum.add(&self.data.records[i]);
        }
        const SIZE: usize = 20;
        self.report.offset = self
            .report
            .offset
            .min(rows.len().saturating_sub(1) / SIZE * SIZE);
        let offset = self.report.offset;
        let total_rows = rows.len();
        crate::desktop::panel(ui).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    ui.text(format!("共 {total_rows} 笔")).font_semibold();
                    ui.text(sum.display()).text_sm().muted().w_fill();
                    if total_rows > SIZE {
                        if ui.button("上一页").small().outline().disabled(offset == 0).clicked() {
                            self.report.offset = offset.saturating_sub(SIZE);
                        }
                        if ui
                            .button("下一页")
                            .small()
                            .outline()
                            .disabled(offset + SIZE >= total_rows)
                            .clicked()
                        {
                            self.report.offset = offset + SIZE;
                        }
                    }
                });
            ui.separator();
            self.list_rows(ui, &rows[offset..total_rows.min(offset + SIZE)]);
            ui.separator();
            self.export(ui, false, |s| s.data.details_csv(&rows));
        });
    }
    pub(super) fn statistics(&mut self, ui: &mut Ui<'_>) {
        // 统计页分层：周期选择面板 -> 收支汇总与分类占比面板 -> 分期明细面板 -> 近半年资产估算面板。
        if self.report.anchor.is_empty() {
            self.report.anchor = Local::now().date_naive().to_string();
        }
        crate::desktop::panel(ui).children(|ui| {
            let f = &mut self.report;
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    ui.segmented(&mut f.period).aria_label("统计周期").children(|g| {
                        g.item(0, "周");
                        g.item(1, "月");
                        g.item(2, "年");
                    });
                    field(ui, &mut f.anchor, "统计日期", 142.);
                    if ui.button("今天").ghost().small().clicked() {
                        f.anchor = Local::now().date_naive().to_string();
                    }
                });
        });
        let Ok(day) = date(&self.report.anchor) else {
            let danger = ui.theme().danger;
            crate::desktop::panel(ui).children(|ui| {
                ui.text("统计日期应为 YYYY-MM-DD").text_color(danger);
            });
            return;
        };
        let period = self.report.period;
        let anchor_year = self.report.anchor[..4].to_string();
        let mut buckets = BTreeMap::<String, Totals>::new();
        let annual = period == 2;
        if annual {
            for m in 1..=12 {
                buckets.insert(format!("{anchor_year}-{m:02}"), Totals::default());
            }
        } else {
            let start = if period == 0 {
                day - Days::new(day.weekday().num_days_from_monday().into())
            } else {
                day.with_day(1).unwrap()
            };
            let end = if period == 0 {
                start + Days::new(7)
            } else {
                start + Months::new(1)
            };
            for d in start.iter_days().take_while(|d| *d < end) {
                buckets.insert(d.to_string(), Totals::default());
            }
        }
        let mut cats = BTreeMap::<String, i128>::new();
        let mut sum = Totals::default();
        for r in &self.data.records {
            if r.book != self.book {
                continue;
            }
            if let Some(t) = buckets.get_mut(if annual { &r.date[..7] } else { &r.date }) {
                t.add(r);
                sum.add(r);
                if !r.income {
                    *cats
                        .entry(r.category.split('/').next().unwrap().to_owned())
                        .or_default() += i128::from(r.amount);
                }
            }
        }
        let mut categories: Vec<_> = cats.into_iter().collect();
        categories.sort_by_key(|(_, v)| std::cmp::Reverse(*v));
        crate::desktop::panel(ui).children(|ui| {
            ui.text("收支统计").font_semibold();
            metric_strip(
                ui,
                &[
                    ("收入", format!("¥{}", money(sum.income))),
                    ("支出", format!("¥{}", money(sum.expense))),
                    ("结余", format!("¥{}", money(sum.income - sum.expense))),
                ],
            );
            if !categories.is_empty() {
                ui.separator();
                ui.text("支出分类占比").text_sm().font_semibold().muted();
                for (c, total) in categories {
                    let pct = if sum.expense > 0 {
                        total * 100 / sum.expense
                    } else {
                        0
                    };
                    let ratio = if sum.expense > 0 {
                        (total as f64 / sum.expense as f64).clamp(0., 1.)
                    } else {
                        0.
                    };
                    ui.row().w_fill().items_center().gap(10).children(|ui| {
                        ui.text(c).w(84).truncate();
                        ui.progress(ratio).w_fill();
                        ui.text(format!("¥{} · {pct}%", money(total))).text_sm().muted();
                    });
                }
            }
            if annual {
                ui.separator();
                self.export(ui, true, |_| {
                    let mut out = String::from("月份,收入,支出,结余\r\n");
                    for (m, t) in &buckets {
                        out.push_str(&format!(
                            "{m},{},{},{}\r\n",
                            money(t.income),
                            money(t.expense),
                            money(t.income - t.expense)
                        ));
                    }
                    out
                });
            }
        });
        crate::desktop::panel(ui).children(|ui| {
            ui.text(if annual { "逐月收支" } else { "逐日收支" })
                .font_semibold();
            for (idx, (key, t)) in buckets.into_iter().enumerate() {
                if idx > 0 {
                    ui.separator();
                }
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(key).text_sm().w(92);
                    ui.text(t.display()).text_sm().muted().w_fill();
                });
            }
        });
        crate::desktop::panel(ui).children(|ui| {
            ui.text("近半年月末资产估算 · 全部账户").font_semibold();
            let base: i128 = self
                .data
                .accounts
                .values()
                .map(|a| i128::from(a.balance))
                .sum();
            let now = Local::now().date_naive().with_day(1).unwrap();
            for (idx, i) in (0..6).rev().enumerate() {
                if idx > 0 {
                    ui.separator();
                }
                let month = (now - Months::new(i)).format("%Y-%m").to_string();
                let later: i128 = self
                    .data
                    .records
                    .iter()
                    .filter(|r| r.date[..7] > month[..])
                    .map(|r| i128::from(r.signed()))
                    .sum();
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(month).text_sm().muted().w_fill();
                    ui.text(format!("¥{}", money(base - later))).font_semibold();
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(book: &str, date: &str, time: &str) -> Record {
        Record {
            book: book.into(),
            account: CASH.into(),
            category: "餐饮".into(),
            income: false,
            amount: 100,
            date: date.into(),
            time: time.into(),
            note: String::new(),
            tags: Vec::new(),
        }
    }
    #[test]
    fn keep_recent_matches_sorted_records() {
        let mut data = Data::default();
        data.records = (1..=7)
            .map(|d| record(DEFAULT, &format!("2024-01-0{d}"), "08:00"))
            .collect();
        let sorted = data.sorted(DEFAULT, &Report::default()).unwrap();
        let mut recent = Vec::with_capacity(RECENT_LIMIT);
        for i in 0..data.records.len() {
            data.keep_recent(&mut recent, i);
        }
        assert_eq!(recent, sorted[..RECENT_LIMIT]);
    }
}
