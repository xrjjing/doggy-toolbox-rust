use super::*;

#[derive(Default)]
pub(super) struct BudgetForm {
    index: Option<usize>,
    name: String,
    amount: String,
    category: String,
    annual: bool,
}
#[derive(Default)]
pub(super) struct Forms {
    pub budget: BudgetForm,
    book: String,
    category: String,
    parent: String,
    income: bool,
    account: String,
    kind: usize,
    opening: String,
    limit: String,
    billing: String,
    repayment: String,
    from: String,
    to: String,
    amount: String,
    operation: usize,
}
fn day(s: &str) -> Result<u8, String> {
    if s.trim().is_empty() {
        return Ok(0);
    }
    s.trim()
        .parse::<u8>()
        .ok()
        .filter(|d| (1..=28).contains(d))
        .ok_or_else(|| "账单日和还款日应为 1 至 28 或留空".into())
}
impl Forms {
    fn new_account(&self) -> Result<(String, Account), String> {
        let mut a = Account {
            kind: TYPES[self.kind].into(),
            ..Account::default()
        };
        if !self.opening.trim().is_empty() {
            a.balance = cents(&self.opening, true)?;
        }
        if a.kind == "信用卡" {
            if !self.limit.trim().is_empty() {
                a.credit_limit = cents(&self.limit, true)?;
            }
            a.billing_day = day(&self.billing)?;
            a.repayment_day = day(&self.repayment)?;
        }
        Ok((name(&self.account)?, a))
    }
}
impl Ledger {
    pub(super) fn accounts(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 账户页分为：资产汇总 -> 账户清单 -> 新增账户 -> 转账/对账/合并操作。
        self.assets(ui);
        crate::desktop::panel(ui).children(|ui| {
            ui.text("账户清单").font_semibold();
            for (idx, (n, a)) in self.data.accounts.iter().enumerate() {
                if idx > 0 {
                    ui.separator();
                }
                let details = if a.kind == "信用卡" {
                    format!(
                        "额度 ¥{} · 账单日 {} · 还款日 {}",
                        money(a.credit_limit),
                        a.billing_day,
                        a.repayment_day
                    )
                } else {
                    String::new()
                };
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.column().w_fill().gap(2).children(|ui| {
                        ui.row().w_fill().items_center().gap(6).children(|ui| {
                            ui.text(n).font_semibold();
                            ui.text(&a.kind).text_sm().muted();
                        });
                        if !details.is_empty() {
                            ui.text(details).text_sm().muted();
                        }
                    });
                    ui.text(format!("¥{}", money(a.balance))).font_semibold();
                });
            }
        });
        let mut add_clicked = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.text("新增账户").font_semibold();
            let f = &mut self.manage;
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    field(ui, &mut f.account, "账户名称", 150.);
                    ui.select(
                        &mut f.kind,
                        &TYPES.into_iter().enumerate().collect::<Vec<_>>(),
                    )
                    .w(110);
                    field(ui, &mut f.opening, "期初余额（元）", 148.);
                    if TYPES[f.kind] != "信用卡" && ui.button("添加账户").primary().clicked() {
                        add_clicked = true;
                    }
                });
            if TYPES[f.kind] == "信用卡" {
                ui.row()
                    .w_fill()
                    .items_center()
                    .flex_wrap()
                    .gap(8)
                    .children(|ui| {
                        field(ui, &mut f.limit, "额度（元）", 140.);
                        field(ui, &mut f.billing, "账单日", 110.);
                        field(ui, &mut f.repayment, "还款日", 110.);
                        if ui.button("添加账户").primary().clicked() {
                            add_clicked = true;
                        }
                    });
            }
        });
        if add_clicked {
            let new = self.manage.new_account();
            if self.save(db, |d| {
                let (n, a) = new?;
                if d.accounts.insert(n, a).is_some() {
                    return Err("账户重名".into());
                }
                Ok("账户已添加".into())
            }) {
                let f = &mut self.manage;
                f.account.clear();
                f.opening.clear();
                f.limit.clear();
                f.billing.clear();
                f.repayment.clear();
            }
        }
        if !self.data.accounts.contains_key(&self.manage.from) {
            self.manage.from = CASH.into();
        }
        if !self.data.accounts.contains_key(&self.manage.to) {
            self.manage.to = self
                .data
                .accounts
                .keys()
                .find(|n| **n != self.manage.from)
                .cloned()
                .unwrap_or_else(|| CASH.into());
        }
        let accounts = choices(self.data.accounts.keys().map(String::as_str));
        let mut go = false;
        crate::desktop::panel(ui).children(|ui| {
            let f = &mut self.manage;
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    ui.text("资金变动").font_semibold();
                    ui.spacer();
                    if ui
                        .segmented(&mut f.operation)
                        .aria_label("账户操作")
                        .children(|g| {
                            g.item(0, "转账");
                            g.item(1, "对账");
                            g.item(2, "合并账户");
                        })
                    {
                        f.amount.clear();
                    }
                });
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    ui.select(&mut f.from, &accounts).w(146);
                    if f.operation != 1 {
                        ui.text("至").text_sm().muted();
                        ui.select(&mut f.to, &accounts).w(146);
                    }
                    if f.operation != 2 {
                        field(
                            ui,
                            &mut f.amount,
                            if f.operation == 1 {
                                "实际余额（元）"
                            } else {
                                "转账金额（元）"
                            },
                            154.,
                        );
                    }
                    if f.operation == 1 && ui.button("校正余额").outline().clicked() {
                        go = true;
                    } else if f.operation == 0 && ui.button("执行转账").outline().clicked() {
                        go = true;
                    }
                });
            if f.operation == 2 {
                ui.text("将全部账本中的关联记录和余额迁至目标账户，再删除原账户。")
                    .text_sm()
                    .muted()
                    .w_fill();
                let (from, to) = (f.from.clone(), f.to.clone());
                if confirm(
                    ui,
                    &format!("合并 {from} 至 {to}"),
                    "全部账本的关联记录和余额会转至目标账户，原账户将不再保留。",
                ) {
                    go = true;
                }
            }
        });
        if go {
            let (from, to) = (self.manage.from.clone(), self.manage.to.clone());
            let op = self.manage.operation;
            let amount = cents(&self.manage.amount, op == 1);
            if self.save(db, |d| match op {
                2 => d.merge_account(&from, &to),
                1 => {
                    let a = d.accounts.get_mut(&from).ok_or("账户不存在")?;
                    let before = a.balance;
                    a.balance = amount?;
                    Ok(format!(
                        "已对账，差额 ¥{}",
                        money(i128::from(a.balance) - i128::from(before))
                    ))
                }
                _ => d.transfer(&from, &to, amount?),
            }) {
                self.manage.amount.clear();
                if op == 2 && self.entry.account == from {
                    self.entry.account = to;
                }
            }
        }
    }
    pub(super) fn budgets(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 编辑只改名称和限额，原账本、周期和分类仍决定哪些流水计入预算。
        let index = self.manage.budget.index;
        let mut save_clicked = false;
        let mut cancel = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.text(if index.is_some() { "修改预算" } else { "新增预算" }).font_semibold();
            let f = &mut self.manage.budget;
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    field(ui, &mut f.name, "预算名称", 156.);
                    field(ui, &mut f.amount, "限额（元）", 136.);
                    if index.is_some() {
                        save_clicked = ui.button("保存预算").primary().clicked();
                        cancel = ui.button("取消编辑").ghost().clicked();
                    } else {
                        ui.segmented(&mut f.annual)
                            .aria_label("预算周期")
                            .children(|g| {
                                g.item(false, "每月");
                                g.item(true, "每年");
                            });
                        let mut cats = choices(self.data.categories(false));
                        cats.insert(0, (String::new(), "全部支出"));
                        ui.select(&mut f.category, &cats).w(146);
                        save_clicked = ui.button("添加预算").primary().clicked();
                    }
                });
        });
        if cancel {
            self.manage.budget = Default::default();
            self.notice.clear();
        } else if save_clicked {
            let f = &self.manage.budget;
            let book = self.book.clone();
            let n = name(&f.name);
            let amount = cents(&f.amount, false);
            let annual = f.annual;
            let category = f.category.clone();
            if self.save(db, |d| {
                if let Some(i) = index {
                    d.budgets[i].name = n?;
                    d.budgets[i].amount = amount?;
                    return Ok("预算已更新".into());
                }
                d.budgets.push(Budget {
                    book,
                    name: n?,
                    amount: amount?,
                    category,
                    annual,
                });
                Ok("预算已添加".into())
            }) {
                self.manage.budget = Default::default();
            }
        }
        let today = Local::now().date_naive().to_string();
        let mut remove = None;
        let items: Vec<_> = self
            .data
            .budgets
            .iter()
            .enumerate()
            .filter(|(_, b)| b.book == self.book)
            .collect();
        crate::desktop::panel(ui).children(|ui| {
            ui.text("预算进度").font_semibold();
            if items.is_empty() {
                ui.text("当前账本暂未设置预算").text_sm().muted();
            }
            for (pos, (i, b)) in items.into_iter().enumerate() {
                if pos > 0 {
                    ui.separator();
                }
                let used = b.used(&self.data.records, &today);
                let ratio = if b.amount > 0 {
                    (used as f64 / b.amount as f64).clamp(0., 1.)
                } else {
                    0.
                };
                let warn = b.warning(used);
                let category = if b.category.is_empty() {
                    "全部支出"
                } else {
                    &b.category
                };
                ui.key(i, |ui| {
                    ui.column().w_fill().gap(6).children(|ui| {
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .gap(8)
                            .children(|ui| {
                                ui.text(&b.name).font_semibold();
                                ui.text(format!(
                                    "{} · {category}",
                                    if b.annual { "本年" } else { "本月" }
                                ))
                                .text_sm()
                                .muted()
                                .w_fill();
                                ui.text(format!(
                                    "已用 {} / {} · 剩余 {}",
                                    money(used),
                                    money(b.amount),
                                    money(i128::from(b.amount) - used)
                                ))
                                .text_sm();
                                if !warn.is_empty() {
                                    let danger = ui.theme().danger;
                                    ui.text(warn).text_sm().text_color(danger);
                                }
                                if index == Some(i) {
                                    ui.badge("编辑中");
                                } else if index.is_none() && ui.button("编辑预算").small().outline().clicked() {
                                    self.manage.budget = BudgetForm {
                                        index: Some(i),
                                        name: b.name.clone(),
                                        amount: money(b.amount),
                                        ..Default::default()
                                    };
                                    self.notice.clear();
                                }
                                // 编辑时列表索引必须稳定，保存或取消后再开放删除。
                                if index.is_none() && confirm(
                                    ui,
                                    &format!("删除预算 #{}", i + 1),
                                    &format!("预算「{}」将被移除，已有流水保留。", b.name),
                                ) {
                                    remove = Some(i);
                                }
                            });
                        ui.progress(ratio).w_fill();
                    });
                });
            }
        });
        if let Some(i) = remove {
            self.save(db, |d| {
                d.budgets.remove(i);
                Ok("预算已删除".into())
            });
        }
    }
    pub(super) fn books(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 账本页分为「新建与切换」面板与「账本清单」面板，删除当前账本操作同栏收口。
        let mut create_clicked = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.text("新建账本").font_semibold();
            ui.text("流水与预算按账本独立统计，账户与分类共用。完整备份和恢复请到侧栏「数据中心」。")
                .text_sm()
                .muted()
                .w_fill();
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    field(ui, &mut self.manage.book, "新账本名称", 210.);
                    if ui.button("新建账本").primary().clicked() {
                        create_clicked = true;
                    }
                });
        });
        if create_clicked {
            let n = self.manage.book.trim().to_owned();
            if self.save(db, |d| {
                if !d.books.insert(name(&n)?) {
                    return Err("账本重名".into());
                }
                Ok("已切换至新账本".into())
            }) {
                self.book = n;
                self.manage.book.clear();
                self.entry = Default::default();
                self.manage.budget = Default::default();
                self.report.offset = 0;
            }
        }
        let mut delete_book = false;
        let current = self.book.clone();
        crate::desktop::panel(ui).children(|ui| {
            ui.text("已有账本").font_semibold();
            for (idx, n) in self.data.books.iter().enumerate() {
                if idx > 0 {
                    ui.separator();
                }
                let rec_count = self.data.records.iter().filter(|r| r.book == *n).count();
                let bud_count = self.data.budgets.iter().filter(|b| b.book == *n).count();
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(n).font_semibold();
                    if *n == current {
                        let accent = ui.theme().accent;
                        ui.text("当前").text_sm().text_color(accent);
                    }
                    ui.spacer();
                    ui.text(format!("{rec_count} 笔记录 · {bud_count} 项预算"))
                        .text_sm()
                        .muted();
                });
            }
            if current != DEFAULT {
                ui.separator();
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(8)
                    .children(|ui| {
                        ui.text("删除当前账本会撤销该账本全部收支对账户的影响，并移除流水与预算。")
                            .text_sm()
                            .muted()
                            .w_fill();
                        if confirm(
                            ui,
                            &format!("删除账本 {current}"),
                            "将移除全部流水与预算，并撤销收支对账户余额的影响。",
                        ) {
                            delete_book = true;
                        }
                    });
            }
        });
        if delete_book
            && self.save(db, |d| {
                for i in (0..d.records.len()).rev() {
                    if d.records[i].book == current {
                        d.post(Some(i), None)?;
                    }
                }
                d.budgets.retain(|b| b.book != current);
                d.books.remove(&current);
                Ok("账本已删除".into())
            })
        {
            self.book = DEFAULT.into();
            self.entry = Default::default();
            self.manage.budget = Default::default();
            self.report.offset = 0;
        }
    }
    pub(super) fn categories(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 分类页分为「添加分类」面板与「现有及自定义分类」面板。
        let mut add_clicked = false;
        crate::desktop::panel(ui).children(|ui| {
            let f = &mut self.manage;
            ui.row()
                .w_fill()
                .items_center()
                .flex_wrap()
                .gap(8)
                .children(|ui| {
                    ui.text("分类管理").font_semibold();
                    ui.spacer();
                    if ui
                        .segmented(&mut f.income)
                        .aria_label("分类收支类型")
                        .children(|g| {
                            g.item(false, "支出分类");
                            g.item(true, "收入分类");
                        })
                    {
                        f.parent.clear();
                    }
                });
            let income = f.income;
            let mut parents = choices(self.data.categories(income).filter(|c| !c.contains('/')));
            parents.insert(0, (String::new(), "一级分类"));
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8)
                .children(|ui| {
                    ui.select(&mut f.parent, &parents).w(156);
                    field(ui, &mut f.category, "分类名称", 180.);
                    if ui.button("添加分类").primary().clicked() {
                        add_clicked = true;
                    }
                });
        });
        let income = self.manage.income;
        if add_clicked {
            let n = name(&self.manage.category);
            let parent = self.manage.parent.clone();
            if self.save(db, |d| {
                let mut n = n?;
                if n.contains('/') {
                    return Err("名称不能含 /".into());
                }
                if !parent.is_empty() {
                    n = format!("{parent}/{n}");
                }
                d.custom.push((income, n));
                Ok("分类已添加".into())
            }) {
                self.manage.category.clear();
            }
        }
        let mut remove = None;
        let custom_items: Vec<_> = self
            .data
            .custom
            .iter()
            .filter(|(i, _)| *i == income)
            .map(|(_, c)| c.clone())
            .collect();
        crate::desktop::panel(ui).children(|ui| {
            ui.text("全部可用分类").text_sm().font_semibold().muted();
            ui.text(self.data.categories(income).collect::<Vec<_>>().join(" · "))
                .w_fill();
            ui.separator();
            ui.text("自定义分类").text_sm().font_semibold().muted();
            ui.text("删除自定义分类会包含其子分类，相关记录和预算迁移到同类型的「其他」。")
                .text_sm()
                .muted()
                .w_fill();
            if custom_items.is_empty() {
                ui.text("暂无自定义分类").text_sm().muted();
            } else {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(6)
                    .children(|ui| {
                        for c in &custom_items {
                            if confirm(
                                ui,
                                &format!("删除分类 {c}"),
                                "包含其子分类，相关记录和预算会移至同类型的「其他」。",
                            ) {
                                remove = Some(c.clone());
                            }
                        }
                    });
            }
        });
        if let Some(c) = remove
            && self.save(db, |d| d.remove_category(income, &c))
        {
            self.manage.parent.clear();
            if !income && within(&self.manage.budget.category, &c) {
                self.manage.budget.category = "其他".into();
            }
            if income == self.entry.income && within(&self.entry.category, &c) {
                self.entry.category = "其他".into();
            }
        }
    }
}
