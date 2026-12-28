//! 账本内隔离流水和预算；账户、分类在所有账本间共享。
mod manage;
mod model;
mod reports;
#[cfg(test)]
mod tests;

use crate::store;
use chrono::{Local, Timelike};
use cpui::Ui;
use model::*;
use rusqlite::Connection;
use std::collections::BTreeMap;

const PAGES: &[(usize, &str)] = &[
    (0, "概览"),
    (1, "记一笔"),
    (2, "账单"),
    (3, "统计"),
    (4, "账户"),
    (5, "预算"),
    (6, "账本"),
    (7, "分类"),
];

struct Entry {
    index: Option<usize>,
    amount: String,
    income: bool,
    category: String,
    account: String,
    day: String,
    time: String,
    note: String,
    tags: String,
}
impl Default for Entry {
    fn default() -> Self {
        Self {
            index: None,
            amount: String::new(),
            income: false,
            category: "餐饮".into(),
            account: CASH.into(),
            day: Local::now().date_naive().to_string(),
            time: String::new(),
            note: String::new(),
            tags: String::new(),
        }
    }
}
impl Entry {
    fn record(&self, book: &str) -> Result<Record, String> {
        Ok(Record {
            book: book.into(),
            account: self.account.clone(),
            category: self.category.clone(),
            income: self.income,
            amount: cents(&self.amount, false)?,
            date: self.day.trim().into(),
            time: if self.time.trim().is_empty() {
                Local::now().format("%H:%M").to_string()
            } else {
                self.time.trim().into()
            },
            note: self.note.trim().into(),
            tags: self
                .tags
                .split([',', '，'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
        })
    }
}

pub struct Ledger {
    data: Data,
    book: String,
    page: usize,
    entry: Entry,
    manage: manage::Forms,
    report: reports::Report,
    notice: String,
}

fn choices<'a>(values: impl Iterator<Item = &'a str>) -> Vec<(String, &'a str)> {
    values.map(|s| (s.into(), s)).collect()
}
fn field(ui: &mut Ui<'_>, value: &mut String, label: &str, width: f32) {
    ui.text_input(value)
        .aria_label(label)
        .placeholder(label)
        .w(width);
}
fn confirm(ui: &mut Ui<'_>, action: &str, consequence: &str) -> bool {
    let key = ("ledger", action);
    if ui.button(action).outline().small().clicked() {
        ui.open_dialog(key);
    }
    ui.alert_dialog(key, format!("{action}？"))
        .description(consequence).cancel("取消").confirm("确认").danger().confirmed()
}

impl Ledger {
    /// 由宿主建表。仅文档不存在时使用默认值，解析或引用错误向上传递给恢复事务。
    pub fn load(db: &Connection) -> Result<Self, String> {
        let data: Data = store::get(db, "ledger")?;
        data.validate()?;
        Ok(Self {
            data,
            book: DEFAULT.into(),
            page: 0,
            entry: Entry::default(),
            manage: Default::default(),
            report: Default::default(),
            notice: String::new(),
        })
    }
    /// 先在副本上联动余额、流水和预算，一次写入成功后才替换视图；失败保留表单以便重试。
    fn save(
        &mut self,
        db: &Connection,
        change: impl FnOnce(&mut Data) -> Result<String, String>,
    ) -> bool {
        let mut next = self.data.clone();
        let result = change(&mut next).and_then(|msg| {
            next.validate()?;
            store::put(db, "ledger", &next)?;
            Ok(msg)
        });
        match result {
            Ok(msg) => {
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
    pub fn sidebar(&mut self, ui: &mut Ui<'_>, active: bool) -> bool {
        use cpui::IconName::*;
        let icons = [Home, PlusCircle, Receipt, Diagram, CreditCard, Wallet, Files, Tag];
        let mut selected = active.then_some(self.page);
        for (&(id, name), icon) in PAGES.iter().zip(icons) {
            if id == 4 { ui.sidebar_label("管理"); }
            ui.sidebar_item(&mut selected, Some(id), name).icon(icon);
        }
        if let Some(page) = selected && (!active || page != self.page) {
            self.page = page;
            self.notice.clear();
            return true;
        }
        false
    }

    pub fn ui(&mut self, ui: &mut Ui<'_>, db: &Connection, inline_tabs: bool) {
        // 收起侧栏后，原位显示页签，账本选择始终可用。
        ui.row()
            .w_fill()
            .items_center()
            .flex_wrap()
            .gap(10)
            .children(|ui| {
                if inline_tabs && ui
                    .tabs(&mut self.page, PAGES)
                    .line()
                    .aria_label("记账导航")
                    .changed()
                {
                    self.notice.clear();
                }
                if !inline_tabs { ui.heading(PAGES[self.page].1); }
                ui.spacer();
                ui.row().items_center().gap(6).children(|ui| {
                    ui.text("账本").text_sm().muted();
                    if ui
                        .select(
                            &mut self.book,
                            &choices(self.data.books.iter().map(String::as_str)),
                        )
                        .w(156)
                        .changed()
                    {
                        self.entry = Entry::default();
                        self.manage.budget = Default::default();
                        self.notice.clear();
                        self.report.offset = 0;
                    }
                });
            });
        if !self.notice.is_empty() {
            let t = ui.theme();
            let err = self.notice.starts_with("未保存") || self.notice.starts_with("导出失败");
            let mut bar = ui
                .row()
                .w_fill()
                .px(12)
                .py(8)
                .rounded(t.radius)
                .bg(if err { t.danger.alpha(0.12) } else { t.muted });
            if err {
                bar = bar.border(1, t.danger.alpha(0.35));
            }
            bar.children(|ui| {
                ui.text(&self.notice).text_sm().w_fill();
            });
        }
        ui.key((self.page, self.book.clone()), |ui| match self.page {
            0 => self.overview(ui),
            1 => self.entry_form(ui, db),
            2 => self.records(ui),
            3 => self.statistics(ui),
            4 => self.accounts(ui, db),
            5 => self.budgets(ui, db),
            6 => self.books(ui, db),
            _ => self.categories(ui, db),
        });
    }
    fn edit(&mut self, i: usize) {
        let r = &self.data.records[i];
        self.entry = Entry {
            index: Some(i),
            amount: money(r.amount),
            income: r.income,
            account: r.account.clone(),
            category: r.category.clone(),
            day: r.date.clone(),
            time: r.time.clone(),
            note: r.note.clone(),
            tags: r.tags.join("，"),
        };
        self.page = 1;
        self.notice.clear();
    }
    fn entry_form(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 记一笔按「金额与分类」「时间与补充」「快捷常用」分层，单面板内用细分隔线区隔。
        let index = self.entry.index;
        let mut save_clicked = false;
        let mut cancel_clicked = false;
        let mut delete_confirmed = false;
        crate::desktop::panel(ui).children(|ui| {
            let e = &mut self.entry;
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(10)
                .children(|ui| {
                    if ui
                        .segmented(&mut e.income)
                        .aria_label("收支类型")
                        .children(|g| {
                            g.item(false, "支出");
                            g.item(true, "收入");
                        })
                    {
                        e.category = if e.income { "工资" } else { "餐饮" }.into();
                    }
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("金额（元）").text_sm().muted();
                        ui.text_input(&mut e.amount).aria_label("金额").placeholder("0.00").w(170.);
                    });
                });
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(10)
                .children(|ui| {
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("分类").text_sm().muted();
                        ui.select(&mut e.category, &choices(self.data.categories(e.income)))
                            .w(180);
                    });
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("账户").text_sm().muted();
                        ui.select(
                            &mut e.account,
                            &choices(self.data.accounts.keys().map(String::as_str)),
                        )
                        .w(160);
                    });
                });
            ui.separator();
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(10)
                .children(|ui| {
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("日期").text_sm().muted();
                        ui.text_input(&mut e.day).aria_label("日期").placeholder("YYYY-MM-DD").w(138.);
                    });
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("时间").text_sm().muted();
                        ui.text_input(&mut e.time).aria_label("时间").placeholder("留空取当前时间").w(150.);
                    });
                });
            ui.text_input(&mut e.note)
                .aria_label("备注")
                .placeholder("备注（可选）")
                .w_fill();
            ui.text_input(&mut e.tags)
                .aria_label("标签")
                .placeholder("标签，以逗号分隔，例如：必要，计划内，冲动消费")
                .w_fill();
            ui.separator();
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    if ui
                        .button(if index.is_some() {
                            "保存修改"
                        } else {
                            "保存记录"
                        })
                        .primary()
                        .clicked()
                    {
                        save_clicked = true;
                    }
                    if index.is_some() {
                        if ui.button("取消编辑").ghost().clicked() {
                            cancel_clicked = true;
                        }
                        ui.spacer();
                        if confirm(ui, "删除记录", "将撤销这笔收支对账户余额的影响，无法恢复。")
                        {
                            delete_confirmed = true;
                        }
                    }
                });
        });
        if save_clicked {
            let record = self.entry.record(&self.book);
            if self.save(db, |d| d.post(index, Some(record?))) {
                self.entry = Entry::default();
                if index.is_some() {
                    self.page = 2;
                }
            }
        } else if cancel_clicked {
            self.entry = Entry::default();
            self.page = 2;
        } else if delete_confirmed && self.save(db, |d| d.post(index, None)) {
            self.entry = Entry::default();
            self.page = 2;
        }
        if !self.entry.income && index.is_none() {
            let mut counts: BTreeMap<&str, (usize, i128)> = BTreeMap::new();
            for r in self.data.records.iter().filter(|r| !r.income) {
                let tally = counts.entry(&r.category).or_default();
                tally.0 += 1;
                tally.1 += i128::from(r.amount);
            }
            let mut suggestions = match Local::now().hour() {
                6..=9 => vec!["餐饮/早餐", "交通/地铁", "交通/公交"],
                11..=13 => vec!["餐饮/午餐", "餐饮"],
                17..20 => vec!["餐饮/晚餐", "交通"],
                20..24 => vec!["娱乐", "餐饮/小吃"],
                _ => vec![],
            };
            let mut freq: Vec<_> = counts.keys().copied().collect();
            freq.sort_by_key(|c| std::cmp::Reverse(counts[c].0));
            for c in freq.into_iter().take(3) {
                if !suggestions.contains(&c) {
                    suggestions.push(c);
                }
            }
            if !suggestions.is_empty() {
                crate::desktop::panel(ui).children(|ui| {
                    ui.text("快捷常用").text_sm().font_semibold().muted();
                    ui.row()
                        .w_fill()
                        .items_center()
                        .flex_wrap()
                        .gap(6)
                        .children(|ui| {
                            for c in suggestions.into_iter().take(5) {
                                let average = counts
                                    .get(c)
                                    .map(|&(n, sum)| money((sum + n as i128 / 2) / n as i128));
                                if ui
                                    .button(
                                        average
                                            .as_ref()
                                            .map(|v| format!("{c} ¥{v}"))
                                            .unwrap_or_else(|| c.into()),
                                    )
                                    .small()
                                    .outline()
                                    .clicked()
                                {
                                    self.entry.category = c.into();
                                    if let Some(v) = average {
                                        self.entry.amount = v;
                                    }
                                }
                            }
                        });
                });
            }
        }
    }
}
