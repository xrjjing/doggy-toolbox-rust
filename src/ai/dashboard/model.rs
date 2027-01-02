//! 用量统计模型：筛选、聚合与 CSV 文本。不接触 UI 和文件系统，便于单测。
//! 聚合按引用键收集分组名，只克隆最终展示的分组，避免大数据量下逐行分配字符串。
use super::Row;
use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};
use std::fmt::Write as _;

/// 筛选下拉里代表「未标注」的哨兵值，避免和真实模型/智能体名冲突。
pub(crate) const UNKNOWN: &str = "\u{1}";
/// 明细页只保留最近这么多条，完整数据走导出。
pub(crate) const RECENT_LIMIT: usize = 200;
/// 热力图固定 53 列（周），从本周往前推 52 周。
pub(crate) const HEAT_WEEKS: usize = 53;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Preset {
    Today,
    Days7,
    Days30,
    Days90,
    Year,
    All,
    Custom,
}
impl Default for Preset {
    fn default() -> Self {
        Self::Days30
    }
}
pub(crate) fn preset_label(preset: Preset) -> &'static str {
    match preset {
        Preset::Today => "今天",
        Preset::Days7 => "7 天",
        Preset::Days30 => "30 天",
        Preset::Days90 => "90 天",
        Preset::Year => "1 年",
        Preset::All => "全部",
        Preset::Custom => "自定义",
    }
}
pub(crate) const PRESETS: [Preset; 7] = [
    Preset::Today,
    Preset::Days7,
    Preset::Days30,
    Preset::Days90,
    Preset::Year,
    Preset::All,
    Preset::Custom,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Source {
    #[default]
    All,
    /// 工具箱内 AI 对话记录（`Row::local == true`）。
    Local,
    /// 本机 CLI 日志（`Row::local == false`）。
    Logs,
}
pub(crate) fn source_label(local: bool) -> &'static str {
    if local { "工具箱内部" } else { "CLI 日志" }
}
pub(crate) const SOURCES: [(Source, &str); 3] = [
    (Source::All, "全部来源"),
    (Source::Local, "工具箱内部"),
    (Source::Logs, "CLI 日志"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum DonutDim {
    #[default]
    Model,
    Project,
    Agent,
    Token,
}
pub(crate) fn dim_label(dim: DonutDim) -> &'static str {
    match dim {
        DonutDim::Model => "模型",
        DonutDim::Project => "项目",
        DonutDim::Agent => "智能体",
        DonutDim::Token => "Token",
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Filter {
    pub preset: Preset,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub source: Source,
    pub agent: String,
    pub model: String,
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            preset: Preset::default(),
            from: None,
            to: None,
            source: Source::All,
            agent: String::new(),
            model: String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct DateRange {
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
}
impl DateRange {
    /// 只要有一端有界，无时间戳的旧记录就无法判断归属，不纳入范围。
    pub(crate) fn bounded(self) -> bool {
        self.from.is_some() || self.to.is_some()
    }
    pub(crate) fn contains(self, date: NaiveDate) -> bool {
        self.from.is_none_or(|from| date >= from) && self.to.is_none_or(|to| date <= to)
    }
}

impl Filter {
    pub(crate) fn range(&self, today: NaiveDate) -> DateRange {
        let back = |days: i64| today - Duration::days(days);
        match self.preset {
            Preset::Today => DateRange { from: Some(today), to: Some(today) },
            Preset::Days7 => DateRange { from: Some(back(6)), to: Some(today) },
            Preset::Days30 => DateRange { from: Some(back(29)), to: Some(today) },
            Preset::Days90 => DateRange { from: Some(back(89)), to: Some(today) },
            Preset::Year => DateRange { from: Some(back(364)), to: Some(today) },
            Preset::All => DateRange { from: None, to: None },
            Preset::Custom => match (self.from, self.to) {
                // 自定义区间开始晚于结束时按交换后的区间统计，和界面提示一致。
                (Some(a), Some(b)) if a > b => DateRange { from: Some(b), to: Some(a) },
                (from, to) => DateRange { from, to },
            },
        }
    }
}

/// Unix 秒转为本地时间；0 或明显越界的旧数据视为无时间。
pub(crate) fn local_time(ts: i64) -> Option<DateTime<Local>> {
    if ts <= 0 {
        return None;
    }
    let dt = Local.timestamp_opt(ts, 0).single()?;
    (2000..=2100).contains(&dt.year()).then_some(dt)
}

pub(crate) fn format_time(ts: i64) -> String {
    match local_time(ts) {
        Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
        None => "时间未知".into(),
    }
}

pub(crate) fn matches_choice(choice: &str, value: &str) -> bool {
    if choice.is_empty() {
        true
    } else if choice == UNKNOWN {
        value.trim().is_empty()
    } else {
        value.trim() == choice
    }
}

pub(crate) fn filter_matches(filter: &Filter, row: &Row) -> bool {
    let source_ok = match filter.source {
        Source::All => true,
        Source::Local => row.local,
        Source::Logs => !row.local,
    };
    source_ok && matches_choice(&filter.agent, &row.agent) && matches_choice(&filter.model, &row.model)
}

pub(crate) fn date_allowed(range: DateRange, date: Option<NaiveDate>) -> bool {
    match date {
        Some(date) => range.contains(date),
        None => !range.bounded(),
    }
}

pub(crate) fn row_at<'a>(external: &'a [Row], internal: &'a [Row], idx: u32) -> Option<&'a Row> {
    let idx = idx as usize;
    if idx < external.len() {
        external.get(idx)
    } else {
        internal.get(idx - external.len())
    }
}

pub(crate) const TOKEN_LABELS: [&str; 4] = ["净输入", "缓存读取", "缓存写入", "输出"];

pub(crate) fn model_label(model: &str) -> &str {
    let model = model.trim();
    if model.is_empty() { "未标注模型" } else { model }
}
pub(crate) fn project_label(project: &str) -> &str {
    let project = project.trim();
    if project.is_empty() { "未指定项目" } else { project }
}
pub(crate) fn agent_label(agent: &str) -> &str {
    let agent = agent.trim();
    if agent.is_empty() { "未标注智能体" } else { agent }
}

impl Row {
    pub(crate) fn total(&self) -> u64 {
        self.input
            .saturating_add(self.read)
            .saturating_add(self.write)
            .saturating_add(self.output)
    }
}

/// 单条请求的结果：内部轮次按持久化结束状态判定，外部日志缺少可靠结束语义时为 `None`。
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Success,
    Cancelled,
    Failed,
}

pub(crate) fn outcome_label(outcome: Option<Outcome>) -> &'static str {
    match outcome {
        Some(Outcome::Success) => "成功",
        Some(Outcome::Cancelled) => "已取消",
        Some(Outcome::Failed) => "失败",
        None => "未提供",
    }
}

/// 不从耗时或缺失字段猜测结果：无错误为完成，显式停止/取消或未收到完成信号为取消，其余为失败。
pub(crate) fn turn_outcome(error: &str) -> Outcome {
    let error = error.trim();
    if error.is_empty() {
        Outcome::Success
    } else if error == "已停止生成"
        || error == "生成中断，未收到完成信号"
        || error.contains("已取消")
    {
        Outcome::Cancelled
    } else {
        Outcome::Failed
    }
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(crate) struct Totals {
    pub rows: usize,
    pub undated: usize,
    pub input: u64,
    pub output: u64,
    pub read: u64,
    pub write: u64,
    pub cost: f64,
    /// 提供了费用的记录数；少于 rows 时界面标注缺失数。
    pub cost_known: usize,
    pub requests: u64,
    /// 提供了请求数的记录数。
    pub requests_known: usize,
    pub success: usize,
    pub cancelled: usize,
    pub failed: usize,
}
impl Totals {
    pub(crate) fn total(&self) -> u64 {
        self.input
            .saturating_add(self.read)
            .saturating_add(self.write)
            .saturating_add(self.output)
    }
    pub(crate) fn prompt(&self) -> u64 {
        self.input
            .saturating_add(self.read)
            .saturating_add(self.write)
    }
    /// Kettu 的「来自缓存」：缓存读取 ÷ 全部 Token。
    pub(crate) fn cache_share(&self) -> Option<f64> {
        let total = self.total();
        (total > 0).then(|| self.read as f64 / total as f64)
    }
    /// CC Switch 的「缓存命中率」：缓存读取 ÷ 全部输入 Token（含缓存读取与写入）。
    pub(crate) fn cache_hit(&self) -> Option<f64> {
        let prompt = self.prompt();
        (prompt > 0).then(|| self.read as f64 / prompt as f64)
    }
    /// 已知终态条数；状态未知的记录不计入成功率分母。
    pub(crate) fn known_outcomes(&self) -> usize {
        self.success
            .saturating_add(self.cancelled)
            .saturating_add(self.failed)
    }
    pub(crate) fn unknown_outcomes(&self) -> usize {
        self.rows.saturating_sub(self.known_outcomes())
    }
    pub(crate) fn success_rate(&self) -> Option<f64> {
        let known = self.known_outcomes();
        (known > 0).then(|| self.success as f64 / known as f64)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Granularity {
    #[default]
    Day,
    /// 「今天」预设按小时展示 24 根柱。
    Hour,
    Month,
    Year,
}
impl Granularity {
    pub(crate) fn unit(self) -> &'static str {
        match self {
            Granularity::Hour => "时",
            Granularity::Day => "日",
            Granularity::Month => "月",
            Granularity::Year => "年",
        }
    }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Bucket {
    /// 坐标轴上的短标签。
    pub label: String,
    /// 悬停提示里的完整时间。
    pub tip: String,
    /// 与 `Trend::agents` 一一对应的 Token 数。
    pub values: Vec<u64>,
}
impl Bucket {
    pub(crate) fn total(&self) -> u64 {
        self.values.iter().copied().fold(0, u64::saturating_add)
    }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Trend {
    pub granularity: Granularity,
    /// 堆叠柱的智能体分色顺序（按总量降序，仅保留有 Token 的）。
    pub agents: Vec<String>,
    pub buckets: Vec<Bucket>,
    /// 当前时间桶的平均 Token；平均线直接使用它。
    pub average: f64,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Slice {
    pub label: String,
    pub value: u64,
}
#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Breakdown {
    pub items: Vec<Slice>,
    pub total: u64,
}
impl Breakdown {
    pub(crate) fn share(&self, value: u64) -> f64 {
        if self.total == 0 { 0. } else { value as f64 / self.total as f64 }
    }
}

fn breakdown(map: BTreeMap<&str, u64>, top: usize) -> Breakdown {
    let total: u64 = map.values().copied().fold(0u64, u64::saturating_add);
    let mut entries: Vec<(&str, u64)> = map.into_iter().filter(|(_, v)| *v > 0).collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let mut items = Vec::with_capacity(entries.len().min(top) + 1);
    let mut rest = 0u64;
    for (i, (label, value)) in entries.into_iter().enumerate() {
        if i < top {
            items.push(Slice { label: label.to_owned(), value });
        } else {
            rest = rest.saturating_add(value);
        }
    }
    if rest > 0 {
        items.push(Slice { label: "其他".into(), value: rest });
    }
    Breakdown { items, total }
}

pub(crate) fn token_breakdown(totals: &Totals) -> Breakdown {
    let parts = [totals.input, totals.read, totals.write, totals.output];
    let items = TOKEN_LABELS
        .iter()
        .zip(parts)
        .filter(|(_, value)| *value > 0)
        .map(|(label, value)| Slice { label: (*label).into(), value })
        .collect();
    Breakdown { items, total: totals.total() }
}

/// 热力图单日聚合：除 Token 外同时保留费用/请求的已知数，悬停时标明缺失状态。
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct HeatCell {
    pub tokens: u64,
    pub rows: u32,
    pub cost: f64,
    pub cost_known: u32,
    pub requests: u64,
    pub requests_known: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Heatmap {
    /// 第一列（周一）的日期，共 HEAT_WEEKS 周。
    pub start: NaiveDate,
    pub today: NaiveDate,
    /// 按周优先排列：下标 = 距离 start 的天数；超过今天的位置保持空。
    pub cells: Vec<HeatCell>,
    pub max: u64,
    pub active_days: usize,
    pub current_streak: usize,
    pub longest_streak: usize,
}
impl Heatmap {
    pub(crate) fn cell_date(&self, index: usize) -> NaiveDate {
        self.start + Duration::days(index as i64)
    }
    /// 0 表示无记录；有记录但 Token 为 0 时至少给 1 档，避免活跃日隐身。
    pub(crate) fn level(&self, index: usize) -> u8 {
        let cell = &self.cells[index];
        if cell.rows == 0 {
            0
        } else if self.max == 0 {
            1
        } else {
            ((cell.tokens as f64 / self.max as f64 * 4.).ceil() as u8).clamp(1, 4)
        }
    }
}

pub(crate) fn heat_start(today: NaiveDate) -> NaiveDate {
    let offset = today.weekday().num_days_from_monday() as i64 + (HEAT_WEEKS as i64 - 1) * 7;
    today - Duration::days(offset)
}

impl Default for Heatmap {
    fn default() -> Self {
        Self {
            start: NaiveDate::from_ymd_opt(2000, 1, 1).unwrap(),
            today: NaiveDate::from_ymd_opt(2000, 1, 1).unwrap(),
            cells: vec![HeatCell::default(); HEAT_WEEKS * 7],
            max: 0,
            active_days: 0,
            current_streak: 0,
            longest_streak: 0,
        }
    }
}

#[derive(Clone, Default, PartialEq, Debug)]
pub(crate) struct Snapshot {
    pub totals: Totals,
    /// 今日概览：固定今天、只受来源/模型/智能体筛选影响，不受日期预设影响。
    pub today: Totals,
    pub trend: Trend,
    pub by_model: Breakdown,
    pub by_project: Breakdown,
    pub by_agent: Breakdown,
    pub by_token: Breakdown,
    pub heat: Heatmap,
    pub hourly: [u64; 24],
    /// 筛选后最近 RECENT_LIMIT 条在「external + internal」中的下标，按时间倒序。
    pub recent: Vec<u32>,
}

impl Snapshot {
    /// 请求日志浮窗文本：按明细排序复用 `recent` 下标和原始 Row，不另复制整份记录。
    pub(crate) fn log_text(&self, external: &[Row], internal: &[Row], oldest_first: bool) -> String {
        let mut text = String::from(LOG_HEADER);
        let push = |idx: u32, text: &mut String| {
            if let Some(row) = row_at(external, internal, idx) {
                text.push('\n');
                text.push_str(&log_line(row));
            }
        };
        if oldest_first {
            for &idx in self.recent.iter().rev() {
                push(idx, &mut text);
            }
        } else {
            for &idx in &self.recent {
                push(idx, &mut text);
            }
        }
        text
    }
}

/// 数据中出现的筛选选项；只在数据变化时随聚合结果一起返回，避免 UI 线程扫描大列表。
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Options {
    pub agents: Vec<String>,
    pub models: Vec<String>,
    pub unknown_agent: bool,
    pub unknown_model: bool,
}

fn add_row(totals: &mut Totals, row: &Row) {
    totals.rows += 1;
    totals.input = totals.input.saturating_add(row.input);
    totals.output = totals.output.saturating_add(row.output);
    totals.read = totals.read.saturating_add(row.read);
    totals.write = totals.write.saturating_add(row.write);
    if let Some(cost) = row.cost
        && cost.is_finite()
    {
        totals.cost += cost;
        totals.cost_known += 1;
    }
    if let Some(requests) = row.requests {
        totals.requests = totals.requests.saturating_add(requests);
        totals.requests_known += 1;
    }
    match row.outcome {
        Some(Outcome::Success) => totals.success += 1,
        Some(Outcome::Cancelled) => totals.cancelled += 1,
        Some(Outcome::Failed) => totals.failed += 1,
        None => {}
    }
}

pub(crate) fn build(
    external: &[Row],
    internal: &[Row],
    filter: &Filter,
    today: NaiveDate,
) -> (Snapshot, Options) {
    let range = filter.range(today);
    let heat_from = heat_start(today);
    // 「今天」预设的趋势按小时展示；其他预设按日/月/年。
    let hourly_trend = filter.preset == Preset::Today;
    let mut totals = Totals::default();
    let mut today_totals = Totals::default();
    let mut day_min: Option<NaiveDate> = None;
    let mut day_max: Option<NaiveDate> = None;
    let mut hourly = [0u64; 24];
    let mut day_agents: HashMap<(&str, NaiveDate), u64> = HashMap::new();
    let mut hour_agents: HashMap<(&str, u8), u64> = HashMap::new();
    let mut heat_days: BTreeMap<NaiveDate, HeatCell> = BTreeMap::new();
    let mut models: BTreeMap<&str, u64> = BTreeMap::new();
    let mut projects: BTreeMap<&str, u64> = BTreeMap::new();
    let mut agents: BTreeMap<&str, u64> = BTreeMap::new();
    let mut agent_set: BTreeSet<&str> = BTreeSet::new();
    let mut model_set: BTreeSet<&str> = BTreeSet::new();
    let mut unknown_agent = false;
    let mut unknown_model = false;
    let mut heap: BinaryHeap<Reverse<Recent>> = BinaryHeap::new();

    for (idx, row) in external.iter().chain(internal.iter()).enumerate() {
        // 选项来源覆盖全部数据，不受当前筛选影响；只借用行内字符串，聚合结束才克隆展示项。
        let agent_raw = row.agent.trim();
        if agent_raw.is_empty() {
            unknown_agent = true;
        } else {
            agent_set.insert(agent_raw);
        }
        let model_raw = row.model.trim();
        if model_raw.is_empty() {
            unknown_model = true;
        } else {
            model_set.insert(model_raw);
        }
        if !filter_matches(filter, row) {
            continue;
        }
        let dt = local_time(row.ts);
        let date = dt.map(|dt| dt.date_naive());
        let agent_key = agent_label(&row.agent);
        // 热力图固定在「近 12 个月」，只受来源/模型/智能体筛选影响，不受日期预设影响。
        if let Some(date) = date
            && date >= heat_from
            && date <= today
        {
            let cell = heat_days.entry(date).or_default();
            cell.rows = cell.rows.saturating_add(1);
            cell.tokens = cell.tokens.saturating_add(row.total());
            if let Some(cost) = row.cost
                && cost.is_finite()
            {
                cell.cost += cost;
                cell.cost_known = cell.cost_known.saturating_add(1);
            }
            if let Some(requests) = row.requests {
                cell.requests = cell.requests.saturating_add(requests);
                cell.requests_known = cell.requests_known.saturating_add(1);
            }
        }
        // 今日概览固定为今天，不受日期范围影响。
        if date == Some(today) {
            add_row(&mut today_totals, row);
        }
        if !date_allowed(range, date) {
            continue;
        }
        if let Some(dt) = dt {
            let day = dt.date_naive();
            day_min = Some(day_min.map_or(day, |min| min.min(day)));
            day_max = Some(day_max.map_or(day, |max| max.max(day)));
            let hour = dt.hour() as u8;
            hourly[hour as usize] = hourly[hour as usize].saturating_add(row.total());
            if hourly_trend {
                let entry = hour_agents.entry((agent_key, hour)).or_default();
                *entry = entry.saturating_add(row.total());
            } else {
                let entry = day_agents.entry((agent_key, day)).or_default();
                *entry = entry.saturating_add(row.total());
            }
        }
        add_row(&mut totals, row);
        if date.is_none() {
            totals.undated += 1;
        }
        let tokens = row.total();
        let entry = models.entry(model_label(&row.model)).or_default();
        *entry = entry.saturating_add(tokens);
        let entry = projects.entry(project_label(&row.project)).or_default();
        *entry = entry.saturating_add(tokens);
        let entry = agents.entry(agent_key).or_default();
        *entry = entry.saturating_add(tokens);
        push_recent(&mut heap, Recent { ts: row.ts, idx: idx as u32 });
    }

    let trend = if hourly_trend {
        build_hourly_trend(&hour_agents, today)
    } else {
        build_trend(&day_agents, day_min, day_max, range)
    };
    let heat = build_heat(&heat_days, today);
    let mut recent: Vec<Recent> = heap.into_iter().map(|item| item.0).collect();
    recent.sort_by(|a, b| b.cmp(a));
    let by_token = token_breakdown(&totals);
    let snapshot = Snapshot {
        totals,
        today: today_totals,
        trend,
        by_model: breakdown(models, 6),
        by_project: breakdown(projects, 6),
        by_agent: breakdown(agents, 6),
        by_token,
        heat,
        hourly,
        recent: recent.into_iter().map(|item| item.idx).collect(),
    };
    let options = Options {
        agents: agent_set.into_iter().map(str::to_owned).collect(),
        models: model_set.into_iter().map(str::to_owned).collect(),
        unknown_agent,
        unknown_model,
    };
    (snapshot, options)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Recent {
    ts: i64,
    idx: u32,
}
impl Ord for Recent {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.ts.cmp(&other.ts).then(self.idx.cmp(&other.idx))
    }
}
impl PartialOrd for Recent {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn push_recent(heap: &mut BinaryHeap<Reverse<Recent>>, item: Recent) {
    if heap.len() < RECENT_LIMIT {
        heap.push(Reverse(item));
    } else if let Some(Reverse(min)) = heap.peek()
        && item > *min
    {
        heap.pop();
        heap.push(Reverse(item));
    }
}

fn sorted_agents(totals: BTreeMap<&str, u64>) -> Vec<String> {
    let mut entries: Vec<(&str, u64)> = totals.into_iter().filter(|(_, v)| *v > 0).collect();
    entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    entries.into_iter().map(|(label, _)| label.to_owned()).collect()
}

/// 「今天」预设：24 个小时桶，按智能体堆叠。
fn build_hourly_trend(hour_agents: &HashMap<(&str, u8), u64>, today: NaiveDate) -> Trend {
    let mut totals: BTreeMap<&str, u64> = BTreeMap::new();
    for (&(agent, _), &value) in hour_agents {
        let entry = totals.entry(agent).or_default();
        *entry = entry.saturating_add(value);
    }
    let agents = sorted_agents(totals);
    if agents.is_empty() {
        return Trend::default();
    }
    let date = today.format("%Y-%m-%d").to_string();
    let mut buckets: Vec<Bucket> = (0..24u8)
        .map(|hour| Bucket {
            label: format!("{hour:02}"),
            tip: format!("{date} {hour:02}:00–{hour:02}:59"),
            values: vec![0; agents.len()],
        })
        .collect();
    for (&(agent, hour), &value) in hour_agents {
        if value == 0 {
            continue;
        }
        if let Some(pos) = agents.iter().position(|name| name == agent) {
            let slot = &mut buckets[hour as usize].values[pos];
            *slot = slot.saturating_add(value);
        }
    }
    let total: u64 = buckets.iter().map(Bucket::total).fold(0, u64::saturating_add);
    let average = total as f64 / buckets.len() as f64;
    Trend { granularity: Granularity::Hour, agents, buckets, average }
}

fn build_trend(
    day_agents: &HashMap<(&str, NaiveDate), u64>,
    day_min: Option<NaiveDate>,
    day_max: Option<NaiveDate>,
    range: DateRange,
) -> Trend {
    let (Some(day_min), Some(day_max)) = (day_min, day_max) else {
        return Trend::default();
    };
    let from = range.from.unwrap_or(day_min);
    let to = range.to.unwrap_or(day_max);
    let (from, to) = if from > to { (to, from) } else { (from, to) };
    let mut totals: BTreeMap<&str, u64> = BTreeMap::new();
    for (&(agent, date), &value) in day_agents {
        if date < from || date > to {
            continue;
        }
        let entry = totals.entry(agent).or_default();
        *entry = entry.saturating_add(value);
    }
    let agents = sorted_agents(totals);
    if agents.is_empty() {
        return Trend::default();
    }
    let span_days = (to - from).num_days();
    let months = (to.year() - from.year()) as i64 * 12 + (to.month() as i64 - from.month() as i64);
    // 按跨度选粒度，保证桶数有界：≤92 天用日，≤120 个月用月，更长用年。
    let granularity = if span_days <= 92 {
        Granularity::Day
    } else if months <= 120 {
        Granularity::Month
    } else {
        Granularity::Year
    };
    let mut buckets: Vec<Bucket> = match granularity {
        Granularity::Day => {
            let mut buckets = Vec::new();
            let mut date = from;
            while date <= to {
                buckets.push(Bucket {
                    label: format!("{:02}-{:02}", date.month(), date.day()),
                    tip: date.format("%Y-%m-%d").to_string(),
                    values: vec![0; agents.len()],
                });
                let Some(next) = date.succ_opt() else { break };
                date = next;
            }
            buckets
        }
        Granularity::Month => {
            let count = (months + 1).max(1) as usize;
            (0..count)
                .map(|i| {
                    let total = from.month0() as i32 + i as i32;
                    let year = from.year() + total / 12;
                    let month = total.rem_euclid(12) as u32 + 1;
                    Bucket {
                        label: format!("{:02}-{:02}", year.rem_euclid(100), month),
                        tip: format!("{year:04}-{month:02}"),
                        values: vec![0; agents.len()],
                    }
                })
                .collect()
        }
        _ => {
            let count = (to.year() - from.year()).max(0) as usize + 1;
            (0..count)
                .map(|i| {
                    let year = from.year() + i as i32;
                    Bucket {
                        label: year.to_string(),
                        tip: year.to_string(),
                        values: vec![0; agents.len()],
                    }
                })
                .collect()
        }
    };
    for (&(agent, date), &value) in day_agents {
        if value == 0 || date < from || date > to {
            continue;
        }
        let Some(pos) = agents.iter().position(|name| name == agent) else {
            continue;
        };
        let index = match granularity {
            Granularity::Day => (date - from).num_days().max(0) as usize,
            Granularity::Month => {
                ((date.year() - from.year()) * 12 + (date.month() as i32 - from.month() as i32)).max(0)
                    as usize
            }
            _ => (date.year() - from.year()).max(0) as usize,
        };
        if let Some(bucket) = buckets.get_mut(index) {
            let slot = &mut bucket.values[pos];
            *slot = slot.saturating_add(value);
        }
    }
    let total: u64 = buckets.iter().map(Bucket::total).fold(0, u64::saturating_add);
    let average = if buckets.is_empty() {
        0.
    } else {
        total as f64 / buckets.len() as f64
    };
    Trend { granularity, agents, buckets, average }
}

fn build_heat(heat_days: &BTreeMap<NaiveDate, HeatCell>, today: NaiveDate) -> Heatmap {
    let start = heat_start(today);
    let mut cells = vec![HeatCell::default(); HEAT_WEEKS * 7];
    for (date, cell) in heat_days {
        let offset = (*date - start).num_days();
        if (0..cells.len() as i64).contains(&offset) {
            cells[offset as usize] = *cell;
        }
    }
    let max = cells.iter().map(|cell| cell.tokens).max().unwrap_or(0);
    let active: Vec<bool> = cells.iter().map(|cell| cell.rows > 0).collect();
    let active_days = active.iter().filter(|on| **on).count();
    let mut longest = 0usize;
    let mut run = 0usize;
    for &on in &active {
        if on {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let today_idx = ((today - start).num_days().max(0) as usize).min(cells.len() - 1);
    let mut current = 0usize;
    let mut cursor = if active[today_idx] {
        Some(today_idx)
    } else if today_idx > 0 && active[today_idx - 1] {
        Some(today_idx - 1)
    } else {
        None
    };
    while let Some(i) = cursor {
        if !active[i] {
            break;
        }
        current += 1;
        if i == 0 {
            break;
        }
        cursor = Some(i - 1);
    }
    Heatmap { start, today, cells, max, active_days, current_streak: current, longest_streak: longest }
}

/// 按当前筛选收集并排序（时间倒序），供显式导出使用。
pub(crate) fn collect_filtered(
    external: &[Row],
    internal: &[Row],
    filter: &Filter,
    today: NaiveDate,
) -> Vec<u32> {
    let range = filter.range(today);
    let mut picked = Vec::new();
    for (idx, row) in external.iter().chain(internal.iter()).enumerate() {
        if !filter_matches(filter, row) {
            continue;
        }
        let date = local_time(row.ts).map(|dt| dt.date_naive());
        if date_allowed(range, date) {
            picked.push(idx as u32);
        }
    }
    picked.sort_by(|&a, &b| {
        let (ra, rb) = (
            row_at(external, internal, a).map_or(0, |r| r.ts),
            row_at(external, internal, b).map_or(0, |r| r.ts),
        );
        rb.cmp(&ra).then(b.cmp(&a))
    });
    picked
}

pub(crate) const CSV_HEADER: &str =
    "时间,时间戳,来源,智能体,模型,项目,净输入,缓存读取,缓存写入,输出,总Token,请求数,费用USD,总耗时ms,状态";

/// 请求日志浮窗表头；只展示既有 Row 的安全字段，不含命令、完整路径或会话内容。
pub(crate) const LOG_HEADER: &str = "时间|来源|智能体|模型|状态|Token|耗时";

pub(crate) fn log_line(row: &Row) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        format_time(row.ts),
        source_label(row.local),
        agent_label(&row.agent),
        model_label(&row.model),
        outcome_label(row.outcome),
        count(row.total()),
        match row.elapsed_ms {
            Some(ms) => format!("{:.1}s", ms as f64 / 1000.),
            None => "—".into(),
        }
    )
}

/// 防表格公式注入：字符串以 = + - @ 或控制空白开头时前置单引号，再做 CSV 引号转义。
fn csv_cell(value: &str) -> String {
    let trimmed = value.trim_start_matches([' ', '\t', '\r', '\n']);
    let risky = trimmed
        .chars()
        .next()
        .is_some_and(|ch| matches!(ch, '=' | '+' | '-' | '@' | '\t' | '\r'));
    let cleaned = if risky { format!("'{value}") } else { value.to_owned() };
    if cleaned.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cleaned.replace('"', "\"\""))
    } else {
        cleaned
    }
}

pub(crate) fn csv_line(row: &Row) -> String {
    let mut line = String::new();
    let _ = write!(
        line,
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        format_time(row.ts),
        row.ts,
        csv_cell(source_label(row.local)),
        csv_cell(agent_label(&row.agent)),
        csv_cell(model_label(&row.model)),
        csv_cell(project_label(&row.project)),
        row.input,
        row.read,
        row.write,
        row.output,
        row.total(),
        row.requests.map(|v| v.to_string()).unwrap_or_default(),
        row.cost
            .filter(|c| c.is_finite())
            .map(|c| format!("{c:.6}"))
            .unwrap_or_default(),
        row.elapsed_ms.map(|v| v.to_string()).unwrap_or_default(),
        row.outcome.map(|outcome| outcome_label(Some(outcome))).unwrap_or_default(),
    );
    line
}

pub(crate) fn compact(value: u64) -> String {
    let trim = |v: f64| {
        let s = format!("{v:.1}");
        s.strip_suffix(".0").unwrap_or(&s).to_owned()
    };
    if value < 1_000 {
        value.to_string()
    } else if value < 1_000_000 {
        format!("{}k", trim(value as f64 / 1_000.))
    } else if value < 1_000_000_000 {
        format!("{}M", trim(value as f64 / 1_000_000.))
    } else {
        format!("{}B", trim(value as f64 / 1_000_000_000.))
    }
}

/// 带千位分隔的完整数字，用于悬停提示与表格。
pub(crate) fn count(value: u64) -> String {
    let text = value.to_string();
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    for (i, ch) in text.chars().enumerate() {
        if i > 0 && (text.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub(crate) fn percent(ratio: f64) -> String {
    format!("{:.1}%", ratio * 100.)
}

pub(crate) fn money(value: f64) -> String {
    if value.abs() >= 1. {
        format!("${value:.2}")
    } else {
        format!("${value:.4}")
    }
}
