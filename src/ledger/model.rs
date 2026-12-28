use chrono::{NaiveDate, NaiveTime};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const TYPES: [&str; 5] = ["现金", "银行卡", "信用卡", "投资", "贷款"];
pub(super) const DEFAULT: &str = "日常生活";
pub(super) const CASH: &str = "现金";
const LIMIT: i64 = 99_999_999_999;

/// 输入单位元，按十进制逐位换算分；不通过浮点数，也不静默截断厘。
pub(super) fn cents(input: &str, allow_zero: bool) -> Result<i64, String> {
    let s = input.trim();
    let (whole, fraction) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || fraction.len() > 2
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err("请输入非负金额，最多两位小数".into());
    }
    let yuan = whole
        .parse::<i64>()
        .ok()
        .filter(|v| *v <= LIMIT / 100)
        .ok_or("金额上限为 999999999.99 元")?;
    let amount = yuan * 100
        + fraction.parse::<i64>().unwrap_or(0) * if fraction.len() == 1 { 10 } else { 1 };
    if amount == 0 && !allow_zero {
        return Err("金额必须大于零".into());
    }
    Ok(amount)
}

pub(super) fn money(amount: impl Into<i128>) -> String {
    let v = amount.into();
    let n = v.unsigned_abs();
    format!("{}{}.{:02}", if v < 0 { "-" } else { "" }, n / 100, n % 100)
}

pub(super) fn date(value: &str) -> Result<NaiveDate, String> {
    value
        .parse::<NaiveDate>()
        .ok()
        .filter(|d| value.len() == 10 && d.to_string() == value && !value.starts_with("0000"))
        .ok_or_else(|| "日期应为有效的 YYYY-MM-DD".into())
}

pub(super) fn name(s: &str) -> Result<String, String> {
    if s.trim().is_empty() || s.trim().chars().count() > 100 {
        return Err("名称需为 1 至 100 个字符".into());
    }
    Ok(s.trim().into())
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Account {
    pub kind: String,
    pub balance: i64,
    pub credit_limit: i64,
    pub billing_day: u8,
    pub repayment_day: u8,
}
impl Default for Account {
    fn default() -> Self {
        Self {
            kind: CASH.into(),
            balance: 0,
            credit_limit: 0,
            billing_day: 0,
            repayment_day: 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub book: String,
    pub account: String,
    pub category: String,
    pub income: bool,
    pub amount: i64,
    pub date: String,
    pub time: String,
    pub note: String,
    pub tags: Vec<String>,
}
impl Record {
    pub fn signed(&self) -> i64 {
        if self.income {
            self.amount
        } else {
            -self.amount
        }
    }
    pub fn kind(&self) -> &'static str {
        if self.income { "收入" } else { "支出" }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Budget {
    pub book: String,
    pub name: String,
    pub category: String,
    pub annual: bool,
    pub amount: i64,
}
impl Budget {
    pub fn includes(&self, r: &Record, day: &str) -> bool {
        let n = if self.annual { 4 } else { 7 };
        !r.income
            && r.book == self.book
            && r.date[..n] == day[..n]
            && within(&r.category, &self.category)
    }
    pub fn used(&self, records: &[Record], day: &str) -> i128 {
        records
            .iter()
            .filter(|r| self.includes(r, day))
            .map(|r| i128::from(r.amount))
            .sum()
    }
    pub fn warning(&self, used: i128) -> &'static str {
        if used > self.amount.into() {
            "已超支"
        } else if used * 5 >= i128::from(self.amount) * 4 {
            "已达 80%"
        } else {
            ""
        }
    }
}

pub(super) fn within(category: &str, parent: &str) -> bool {
    parent.is_empty() || category == parent || category.split('/').next() == Some(parent)
}

// 分类完整路径在收支各自的命名空间中唯一，内置项不需要逐次写入备份。
const EXPENSE: &[&str] = &[
    "餐饮",
    "餐饮/早餐",
    "餐饮/午餐",
    "餐饮/晚餐",
    "餐饮/小吃",
    "交通",
    "交通/地铁",
    "交通/公交",
    "交通/打车",
    "交通/加油",
    "购物",
    "购物/服饰",
    "购物/数码",
    "购物/日用",
    "娱乐",
    "居家",
    "居家/房租",
    "居家/水电",
    "医疗",
    "教育",
    "人情",
    "其他",
];
const INCOME: &[&str] = &["工资", "奖金", "兼职", "投资", "红包", "退款", "其他"];

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Data {
    pub books: BTreeSet<String>,
    pub accounts: BTreeMap<String, Account>,
    pub custom: Vec<(bool, String)>,
    pub budgets: Vec<Budget>,
    pub records: Vec<Record>,
}
impl Default for Data {
    fn default() -> Self {
        Self {
            books: [DEFAULT.into()].into(),
            accounts: [(CASH.into(), Account::default())].into(),
            custom: vec![],
            budgets: vec![],
            records: vec![],
        }
    }
}
impl Data {
    pub fn categories(&self, income: bool) -> impl Iterator<Item = &str> {
        let base = if income { INCOME } else { EXPENSE };
        base.iter().copied().chain(
            self.custom
                .iter()
                .filter(move |(i, _)| *i == income)
                .map(|(_, c)| c.as_str()),
        )
    }
    /// 二次加载和恢复共用校验，拒绝悬空引用，避免坏备份到下一次编辑才报错。
    pub fn validate(&self) -> Result<(), String> {
        if !self.accounts.contains_key(CASH) || !self.books.contains(DEFAULT) {
            return Err("缺少默认账户或账本".into());
        }
        for n in self.accounts.keys().chain(&self.books) {
            if name(n)? != *n {
                return Err("名称含首尾空白".into());
            }
        }
        for a in self.accounts.values() {
            if !TYPES.contains(&a.kind.as_str())
                || !(0..=LIMIT).contains(&a.credit_limit)
                || a.billing_day > 28
                || a.repayment_day > 28
            {
                return Err("账户类型、额度或日期无效".into());
            }
        }
        let mut paths = BTreeSet::new();
        for income in [false, true] {
            for c in self.categories(income) {
                let (parent, leaf) = c.split_once('/').unwrap_or(("", c));
                if leaf.contains('/')
                    || name(leaf)? != leaf
                    || (!parent.is_empty() && !paths.contains(&(income, parent)))
                    || c.starts_with('/')
                    || !paths.insert((income, c))
                {
                    return Err("分类重复或层级不正确".into());
                }
            }
        }
        for r in &self.records {
            date(&r.date)?;
            if r.time.len() != 5 || NaiveTime::parse_from_str(&r.time, "%H:%M").is_err() {
                return Err("时间应为 HH:MM".into());
            }
            if !(1..=LIMIT).contains(&r.amount)
                || !self.books.contains(&r.book)
                || !self.accounts.contains_key(&r.account)
                || !paths.contains(&(r.income, r.category.as_str()))
            {
                return Err("请检查账单的金额、账本、账户和分类".into());
            }
            if r.note.chars().count() > 500 {
                return Err("备注不能超过 500 个字符".into());
            }
        }
        for b in &self.budgets {
            name(&b.name)?;
            if !self.books.contains(&b.book)
                || !(1..=LIMIT).contains(&b.amount)
                || (!b.category.is_empty() && !paths.contains(&(false, b.category.as_str())))
            {
                return Err("预算的账本、金额或分类无效".into());
            }
        }
        Ok(())
    }
    fn adjust(&mut self, account: &str, delta: i64) -> Result<(), String> {
        let balance = &mut self.accounts.get_mut(account).ok_or("账户不存在")?.balance;
        *balance = balance.checked_add(delta).ok_or("余额超出范围")?;
        Ok(())
    }
    /// 只在待提交副本上调用。编辑和删除先撤回旧记录，再应用新记录；换账户同理。
    pub fn post(&mut self, index: Option<usize>, next: Option<Record>) -> Result<String, String> {
        if let Some(i) = index {
            let old = self.records.get(i).ok_or("未找到原记录")?;
            self.adjust(&old.account.clone(), -old.signed())?;
            if next.is_none() {
                self.records.remove(i);
            }
        }
        let Some(r) = next else {
            return Ok("记录已删除，余额已还原".into());
        };
        if !(1..=LIMIT).contains(&r.amount) {
            return Err("金额不正确".into());
        }
        date(&r.date)?;
        self.adjust(&r.account, r.signed())?;
        // 同一分钟的流水按原位置排序，编辑不能把旧账当成刚新增的记录。
        let r = if let Some(i) = index {
            self.records[i] = r;
            &self.records[i]
        } else {
            self.records.push(r);
            self.records.last().unwrap()
        };
        let mut message = "记录已保存".to_owned();
        for b in self.budgets.iter().filter(|b| b.includes(r, &r.date)) {
            let warning = b.warning(b.used(&self.records, &r.date));
            if !warning.is_empty() {
                message.push_str(&format!(" · {}{}", b.name, warning));
            }
        }
        Ok(message)
    }
    /// 转账只改两个余额快照，不计入收支和预算。普通账户转出不能透支。
    pub fn transfer(&mut self, from: &str, to: &str, amount: i64) -> Result<String, String> {
        if from == to || !(1..=LIMIT).contains(&amount) {
            return Err("请选择不同账户并填写有效金额".into());
        }
        let src = self.accounts.get(from).ok_or("转出账户不存在")?;
        if src.kind != "信用卡" && src.balance < amount {
            return Err("转出账户余额不足".into());
        }
        self.adjust(from, -amount)?;
        self.adjust(to, amount)?;
        Ok(format!("已从 {from} 转入 {to} ¥{}", money(amount)))
    }
    pub fn merge_account(&mut self, from: &str, to: &str) -> Result<String, String> {
        if from == CASH || from == to {
            return Err("默认账户不能删除，迁移目标不能是原账户".into());
        }
        let old = self.accounts.remove(from).ok_or("账户不存在")?;
        self.adjust(to, old.balance)?;
        for r in &mut self.records {
            if r.account == from {
                r.account = to.into();
            }
        }
        Ok(format!("账户已合并到 {to}"))
    }
    pub fn remove_category(&mut self, income: bool, path: &str) -> Result<String, String> {
        if !self.custom.iter().any(|(i, c)| *i == income && c == path) {
            return Err("不能删除系统分类".into());
        }
        self.custom
            .retain(|(i, c)| *i != income || !within(c, path));
        for r in &mut self.records {
            if r.income == income && within(&r.category, path) {
                r.category = "其他".into();
            }
        }
        for b in &mut self.budgets {
            if !income && within(&b.category, path) {
                b.category = "其他".into();
            }
        }
        Ok("分类已删除，相关记录和预算已迁移至其他".into())
    }
}
