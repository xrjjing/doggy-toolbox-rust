//! AI 用量统计页：合并本机 CLI 日志（后台线程扫描）与工具箱内部记录，
//! 聚合全部在后台线程进行，避免大日志量在 UI 帧内卡顿。界面渲染在父级滚动视口内。
mod charts;
pub(super) mod logs;
mod model;

use chrono::{Datelike, Local, NaiveDate};
use cpui::{IconName as Icon, Tone, Ui};
use model::{
    Breakdown, DonutDim, Filter, Heatmap, Options, Preset, Snapshot, Trend, Totals, UNKNOWN,
};
pub(crate) use model::{Outcome, turn_outcome};
use std::{
    io::{BufWriter, Write as _},
    path::Path,
    sync::{Arc, mpsc},
};

type ScanResult = Result<(Vec<Row>, Vec<String>), String>;

const REQUEST_LOG_DIALOG: &str = "ai-dashboard-request-log";

/// 扫描器与聚合器共用的单行用量记录。
/// `ts` 为 Unix 秒，旧数据缺失时间时为 0；`input` 为净输入（不含缓存读写），
/// `read`/`write`/`output` 独立计数；`local = true` 表示工具箱内部记录。
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Row {
    pub ts: i64,
    pub agent: String,
    pub model: String,
    pub project: String,
    pub input: u64,
    pub output: u64,
    pub read: u64,
    pub write: u64,
    pub cost: Option<f64>,
    pub requests: Option<u64>,
    /// 本轮或本次请求的总耗时（毫秒）；无耗时来源的日志与旧记录缺字段时为 None。
    #[serde(default)]
    pub elapsed_ms: Option<u64>,
    /// 请求结果；外部日志无可靠结束语义时保持 None，旧缓存缺字段也按未知加载。
    #[serde(default)]
    pub outcome: Option<Outcome>,
    pub local: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct SnapKey {
    rev: u64,
    filter: Filter,
    today: NaiveDate,
}

struct AggResult {
    key: SnapKey,
    snapshot: Snapshot,
    options: Options,
}

#[derive(Default)]
pub(crate) struct Dashboard {
    entered: bool,
    external: Arc<Vec<Row>>,
    internal: Arc<Vec<Row>>,
    data_rev: u64,
    loaded: bool,
    scanning: bool,
    scan_error: String,
    scan_rx: Option<mpsc::Receiver<ScanResult>>,
    warning_text: String,
    updated_at: String,
    filter: Filter,
    dim: DonutDim,
    oldest_first: bool,
    agent_choices: Vec<(String, String)>,
    model_choices: Vec<(String, String)>,
    snapshot: Option<Snapshot>,
    snapshot_key: Option<SnapKey>,
    agg_rx: Option<mpsc::Receiver<AggResult>>,
    agg_key: Option<SnapKey>,
    agg_failed: Option<SnapKey>,
    agg_error: String,
    notice: String,
    notice_error: bool,
    draft_from: Option<cpui::Date>,
    draft_to: Option<cpui::Date>,
    export_path: String,
}

impl Dashboard {
    /// 进入页面时才读取工具箱内部记录；只在进页/手动刷新时调用，不能每帧调用。
    fn refresh_internal(&mut self, assistant: &crate::ai::Assistant) {
        self.internal = Arc::new(assistant.usage_rows());
        self.data_rev = self.data_rev.wrapping_add(1);
    }

    /// 日志扫描只允许一个后台线程在跑；结果通过 Waker 唤醒界面。
    fn start_scan(&mut self, waker: cpui::Waker) {
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.scan_error.clear();
        let (tx, rx) = mpsc::channel();
        self.scan_rx = Some(rx);
        std::thread::spawn(move || {
            let result = logs::scan();
            let _ = tx.send(result);
            waker.wake();
        });
    }

    fn poll_scan(&mut self) {
        let Some(rx) = &self.scan_rx else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.scan_rx = None;
                self.scanning = false;
                self.updated_at = Local::now().format("%H:%M").to_string();
                match result {
                    Ok((rows, warnings)) => {
                        self.loaded = true;
                        self.scan_error.clear();
                        self.warning_text = warning_summary(&warnings);
                        self.external = Arc::new(rows);
                        self.data_rev = self.data_rev.wrapping_add(1);
                    }
                    Err(err) => self.scan_error = err,
                }
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.scan_rx = None;
                self.scanning = false;
                self.scan_error = "日志扫描中断，请刷新重试。".into();
            }
        }
    }

    fn desired_key(&self, today: NaiveDate) -> SnapKey {
        SnapKey { rev: self.data_rev, filter: self.filter.clone(), today }
    }

    /// `prune_filter` 仅在外部日志已成功加载时为 true：
    /// 重进页面扫描未完成或扫描失败时，选项可能只来自内部记录，不能据此清掉用户保留的筛选。
    fn apply_options(&mut self, options: Options, prune_filter: bool) {
        let mut agents = vec![(String::new(), "全部智能体".to_owned())];
        if options.unknown_agent {
            agents.push((UNKNOWN.to_owned(), "未标注智能体".to_owned()));
        }
        agents.extend(options.agents.into_iter().map(|name| (name.clone(), name)));
        self.agent_choices = agents;
        let mut models = vec![(String::new(), "全部模型".to_owned())];
        if options.unknown_model {
            models.push((UNKNOWN.to_owned(), "未标注模型".to_owned()));
        }
        models.extend(options.models.into_iter().map(|name| (name.clone(), name)));
        self.model_choices = models;
        if !prune_filter {
            // 选项可能不全：保留当前筛选值在选项中，避免下拉显示为空。
            if !self.filter.agent.is_empty()
                && !self.agent_choices.iter().any(|(value, _)| value == &self.filter.agent)
            {
                let label =
                    if self.filter.agent == UNKNOWN { "未标注智能体".to_owned() } else { self.filter.agent.clone() };
                self.agent_choices.push((self.filter.agent.clone(), label));
            }
            if !self.filter.model.is_empty()
                && !self.model_choices.iter().any(|(value, _)| value == &self.filter.model)
            {
                let label =
                    if self.filter.model == UNKNOWN { "未标注模型".to_owned() } else { self.filter.model.clone() };
                self.model_choices.push((self.filter.model.clone(), label));
            }
            return;
        }
        // 数据刷新后旧筛选值可能消失；清掉对应条件，避免空筛选永久卡住。
        if !self.filter.agent.is_empty()
            && !self.agent_choices.iter().any(|(value, _)| value == &self.filter.agent)
        {
            self.filter.agent.clear();
        }
        if !self.filter.model.is_empty()
            && !self.model_choices.iter().any(|(value, _)| value == &self.filter.model)
        {
            self.filter.model.clear();
        }
    }

    /// 聚合串行化：同一时刻至多一个后台聚合线程；筛选或数据变化后旧的过期结果直接丢弃。
    fn pump_aggregate(&mut self, waker: cpui::Waker, today: NaiveDate) {
        let received = match &self.agg_rx {
            Some(rx) => match rx.try_recv() {
                Ok(result) => Some(Some(result)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            },
            None => None,
        };
        if let Some(received) = received {
            self.agg_rx = None;
            let pending = self.agg_key.take();
            match received {
                Some(result) => {
                    self.agg_error.clear();
                    self.agg_failed = None;
                    if result.key.rev == self.data_rev {
                        self.apply_options(result.options, self.loaded);
                    }
                    let desired = self.desired_key(today);
                    if result.key == desired {
                        self.snapshot = Some(result.snapshot);
                        self.snapshot_key = Some(result.key);
                    }
                }
                None => {
                    self.agg_error = "汇总中断，请刷新重试。".into();
                    self.agg_failed = pending;
                }
            }
        }
        let desired = self.desired_key(today);
        let ready = self.snapshot.is_some() && self.snapshot_key.as_ref() == Some(&desired);
        let blocked = self.agg_failed.as_ref() == Some(&desired);
        if !ready && self.agg_rx.is_none() && !blocked {
            self.agg_error.clear();
            let external = Arc::clone(&self.external);
            let internal = Arc::clone(&self.internal);
            let filter = self.filter.clone();
            let key = desired;
            let (tx, rx) = mpsc::channel();
            self.agg_rx = Some(rx);
            self.agg_key = Some(key.clone());
            std::thread::spawn(move || {
                let (snapshot, options) = model::build(&external, &internal, &filter, today);
                let _ = tx.send(AggResult { key, snapshot, options });
                waker.wake();
            });
        }
    }

    /// 离开用量页时释放日志、汇总数据及聚合接收端，保留筛选条件与导出路径；
    /// 再次进入时重新读取工具箱内部记录并重新汇总。
    /// 窗口每个非用量页帧都会调用：只有首次离开才释放数据，之后仅非阻塞清掉已完成的扫描结果，
    /// 避免通道里长时间挂着大数组，也避免每帧重复分配。
    pub(crate) fn leave(&mut self) {
        // 非阻塞取一次在途扫描：已完成就直接丢弃结果；仍为空则原样放回。
        if let Some(rx) = self.scan_rx.take() {
            match rx.try_recv() {
                Ok(_) | Err(mpsc::TryRecvError::Disconnected) => self.scanning = false,
                Err(mpsc::TryRecvError::Empty) => self.scan_rx = Some(rx),
            }
        }
        if !self.entered {
            return;
        }
        self.entered = false;
        self.external = Arc::new(Vec::new());
        self.internal = Arc::new(Vec::new());
        self.loaded = false;
        self.data_rev = 0;
        self.warning_text.clear();
        self.updated_at.clear();
        self.scan_error.clear();
        self.snapshot = None;
        self.snapshot_key = None;
        // 丢弃聚合接收端；旧聚合线程结束前无法取消，但其发送会被忽略且不会写回状态。
        self.agg_rx = None;
        self.agg_key = None;
        self.agg_failed = None;
        self.agg_error.clear();
        self.notice.clear();
        self.notice_error = false;
    }

    /// 用量页入口：父级已提供滚动视口。
    pub(crate) fn ui(&mut self, ui: &mut Ui<'_>, assistant: &crate::ai::Assistant) {
        let today = Local::now().date_naive();
        let first = !self.entered;
        if first {
            self.entered = true;
            self.draft_from = to_cpui(self.filter.from);
            self.draft_to = to_cpui(self.filter.to);
            // 首次进入先放入占位选项，加载期间筛选下拉也有可读文字；重进保留旧选项避免闪烁。
            if self.agent_choices.is_empty() {
                self.agent_choices = vec![(String::new(), "全部智能体".into())];
            }
            if self.model_choices.is_empty() {
                self.model_choices = vec![(String::new(), "全部模型".into())];
            }
            self.refresh_internal(assistant);
        }
        self.poll_scan();
        if first && !self.loaded && !self.scanning {
            self.start_scan(ui.waker());
        }
        self.pump_aggregate(ui.waker(), today);
        self.alerts(ui);

        if !self.loaded && self.external.is_empty() && self.internal.is_empty() {
            self.initial_state(ui);
            return;
        }
        self.filter_bar(ui);
        // 筛选条可能刚改动条件，这里立即启动新的后台聚合，不阻塞当前帧。
        self.pump_aggregate(ui.waker(), today);

        let desired = self.desired_key(today);
        let current = self.snapshot.is_some() && self.snapshot_key.as_ref() == Some(&desired);
        if current {
            let snapshot = self.snapshot.take().expect("checked");
            self.render(ui, &snapshot, today);
            self.request_log(ui, &snapshot);
            self.snapshot = Some(snapshot);
        } else if !self.agg_error.is_empty() && self.agg_failed.as_ref() == Some(&desired) {
            self.agg_failed_state(ui);
        } else {
            loading_panel(ui, "正在汇总用量数据…");
        }
    }

    /// 宿主页头里的用量状态与刷新操作：复用宿主标题，条数、更新时间、扫描状态和刷新同排一行。
    pub(crate) fn header_bar(&mut self, ui: &mut Ui<'_>, assistant: &crate::ai::Assistant) {
        let count = self.external.len() + self.internal.len();
        if self.loaded || count > 0 {
            ui.text(format!("{count} 条记录")).text_sm().muted();
        }
        if !self.updated_at.is_empty() {
            ui.text(format!("更新于 {}", self.updated_at)).text_sm().muted();
        }
        ui.spacer();
        if self.scanning {
            ui.row().items_center().gap(6).children(|ui| {
                ui.spinner().size(14);
                ui.text("正在扫描本机日志…").text_sm().muted();
            });
        }
        if ui
            .button("请求日志")
            .icon(Icon::List)
            .outline()
            .small()
            .tooltip("以只读浮窗查看当前筛选下的请求日志，可滚动与复制")
            .clicked()
        {
            ui.open_dialog(REQUEST_LOG_DIALOG);
        }
        if ui
            .button("刷新")
            .icon(Icon::Refresh)
            .outline()
            .small()
            .disabled(self.scanning)
            .tooltip("重新扫描本机日志并读取最新内部记录")
            .clicked()
        {
            self.notice.clear();
            self.notice_error = false;
            self.agg_failed = None;
            self.refresh_internal(assistant);
            self.start_scan(ui.waker());
        }
    }

    fn alerts(&mut self, ui: &mut Ui<'_>) {
        if !self.notice.is_empty() {
            let tone = if self.notice_error { Tone::Danger } else { Tone::Success };
            ui.alert(&self.notice).tone(tone);
        }
        if !self.scan_error.is_empty() && (!self.external.is_empty() || !self.internal.is_empty()) {
            let shown = if self.external.is_empty() { "仅显示工具箱内部记录" } else { "仍显示上次结果" };
            ui.alert(format!("日志刷新失败，{shown}：{}", self.scan_error)).danger();
        }
        if !self.warning_text.is_empty() {
            ui.alert(&self.warning_text).warning();
        }
        if !self.agg_error.is_empty() {
            ui.alert(&self.agg_error).danger();
        }
    }

    fn initial_state(&mut self, ui: &mut Ui<'_>) {
        if !self.scan_error.is_empty() {
            let message = self.scan_error.clone();
            let mut retry = false;
            crate::desktop::panel(ui).children(|ui| {
                ui.empty("日志扫描失败").icon(Icon::Warning).description(message).children(|ui| {
                    if ui.button("重试扫描").primary().clicked() {
                        retry = true;
                    }
                });
            });
            if retry {
                self.scan_error.clear();
                self.start_scan(ui.waker());
            }
        } else {
            loading_panel(ui, "正在扫描本机日志并汇总…");
        }
    }

    fn agg_failed_state(&mut self, ui: &mut Ui<'_>) {
        let message = self.agg_error.clone();
        let mut retry = false;
        crate::desktop::panel(ui).children(|ui| {
            ui.empty("用量汇总失败").icon(Icon::Warning).description(message).children(|ui| {
                if ui.button("重新汇总").primary().clicked() {
                    retry = true;
                }
            });
        });
        if retry {
            self.agg_error.clear();
            self.agg_failed = None;
            ui.request_repaint();
        }
    }

    fn filter_bar(&mut self, ui: &mut Ui<'_>) {
        crate::desktop::panel(ui).p(10).gap(8).children(|ui| {
            ui.flow().w_fill().gap(8).items_center().children(|ui| {
                let mut preset = self.filter.preset;
                if ui
                    .segmented(&mut preset)
                    .small()
                    .aria_label("日期范围")
                    .children(|group| {
                        for value in model::PRESETS {
                            group.item(value, model::preset_label(value));
                        }
                    })
                    && preset != self.filter.preset
                {
                    if preset == Preset::Custom {
                        self.draft_from = to_cpui(self.filter.from);
                        self.draft_to = to_cpui(self.filter.to);
                    }
                    self.filter.preset = preset;
                    self.notice.clear();
                }
                if self.filter.preset == Preset::Custom {
                    ui.row().items_center().gap(6).children(|ui| {
                        ui.text("从").text_sm().muted();
                        let from_changed = ui
                            .date_picker(&mut self.draft_from)
                            .aria_label("开始日期")
                            .placeholder("开始日期")
                            .w(128.)
                            .changed();
                        if from_changed {
                            self.filter.from = from_cpui(self.draft_from);
                            self.notice.clear();
                        }
                        ui.text("到").text_sm().muted();
                        let to_changed = ui
                            .date_picker(&mut self.draft_to)
                            .aria_label("结束日期")
                            .placeholder("结束日期")
                            .w(128.)
                            .changed();
                        if to_changed {
                            self.filter.to = from_cpui(self.draft_to);
                            self.notice.clear();
                        }
                    });
                    ui.text("按本地日期闭区间统计").text_sm().muted();
                }
            });
            ui.flow().w_fill().gap(8).items_center().children(|ui| {
                let source_changed = ui.select(&mut self.filter.source, &model::SOURCES).small().changed();
                let agent_changed = ui
                    .select(&mut self.filter.agent, &self.agent_choices)
                    .w(160)
                    .aria_label("智能体筛选")
                    .changed();
                let model_changed = ui
                    .select(&mut self.filter.model, &self.model_choices)
                    .w(190)
                    .aria_label("模型筛选")
                    .changed();
                if source_changed || agent_changed || model_changed {
                    self.notice.clear();
                }
            });
        });
    }

    fn render(&mut self, ui: &mut Ui<'_>, snapshot: &Snapshot, today: NaiveDate) {
        today_card(ui, &snapshot.today);
        if snapshot.totals.rows == 0 {
            crate::desktop::panel(ui).children(|ui| {
                ui.empty("当前筛选下没有用量记录")
                    .icon(Icon::Database)
                    .description("调整日期范围、来源、模型或智能体筛选后再查看。");
            });
            return;
        }
        cards(ui, &snapshot.totals);
        let narrow = ui.window_size().0 < 990.;
        if narrow {
            crate::desktop::panel(ui).children(|ui| self.trend_card(ui, &snapshot.trend));
            crate::desktop::panel(ui).children(|ui| self.donut_card(ui, snapshot));
            crate::desktop::panel(ui).children(|ui| heat_content(ui, &snapshot.heat));
            crate::desktop::panel(ui).children(|ui| hourly_content(ui, &snapshot.hourly));
        } else {
            ui.row().w_fill().gap(14).items_start().children(|ui| {
                ui.column().w_fill().children(|ui| {
                    crate::desktop::panel(ui).children(|ui| self.trend_card(ui, &snapshot.trend));
                });
                ui.column().w(340.).children(|ui| {
                    crate::desktop::panel(ui).children(|ui| self.donut_card(ui, snapshot));
                });
            });
            ui.row().w_fill().gap(14).items_start().children(|ui| {
                ui.column().w_fill().children(|ui| {
                    crate::desktop::panel(ui).children(|ui| heat_content(ui, &snapshot.heat));
                });
                ui.column().w(340.).children(|ui| {
                    crate::desktop::panel(ui).children(|ui| hourly_content(ui, &snapshot.hourly));
                });
            });
        }
        self.detail(ui, snapshot, today);
    }

    fn trend_card(&mut self, ui: &mut Ui<'_>, trend: &Trend) {
        let unit = trend.granularity.unit();
        let average = model::compact(trend.average.round() as u64);
        ui.row().w_fill().items_center().flex_wrap().gap(8).children(|ui| {
            ui.text("Token 趋势").font_semibold();
            ui.text(format!("按智能体堆叠 · 平均 {average} / {unit}")).text_sm().muted();
            if !trend.agents.is_empty() {
                ui.spacer();
                let t = ui.theme();
                ui.flow().gap(8).items_center().children(|ui| {
                    for (i, name) in trend.agents.iter().enumerate() {
                        ui.row().items_center().gap(4).children(|ui| {
                            ui.column()
                                .w(8)
                                .h(8)
                                .rounded(4)
                                .bg(charts::agent_color(&t, i))
                                .children(|_| {});
                            ui.text(name).text_sm().muted();
                        });
                    }
                });
            }
        });
        charts::trend(ui, trend);
    }

    fn donut_card(&mut self, ui: &mut Ui<'_>, snapshot: &Snapshot) {
        ui.row().w_fill().items_center().flex_wrap().gap(6).children(|ui| {
            ui.text("占比").font_semibold();
            ui.spacer();
            let mut dim = self.dim;
            if ui
                .segmented(&mut dim)
                .small()
                .aria_label("占比维度")
                .children(|group| {
                    for value in [DonutDim::Model, DonutDim::Project, DonutDim::Agent, DonutDim::Token] {
                        group.item(value, model::dim_label(value));
                    }
                })
            {
                self.dim = dim;
            }
        });
        let dim = self.dim;
        let breakdown: &Breakdown = match dim {
            DonutDim::Model => &snapshot.by_model,
            DonutDim::Project => &snapshot.by_project,
            DonutDim::Agent => &snapshot.by_agent,
            DonutDim::Token => &snapshot.by_token,
        };
        if breakdown.items.is_empty() || breakdown.total == 0 {
            ui.text("当前范围内没有占比数据").text_sm().muted();
            return;
        }
        let narrow = ui.window_size().0 < 990.;
        if narrow {
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                charts::donut(ui, dim, breakdown);
                ui.column().w_fill().gap(6).children(|ui| donut_legend(ui, dim, breakdown));
            });
        } else {
            ui.column().w_fill().items_center().gap(10).children(|ui| {
                charts::donut(ui, dim, breakdown);
                ui.column().w_fill().gap(6).children(|ui| donut_legend(ui, dim, breakdown));
            });
        }
    }

    fn detail(&mut self, ui: &mut Ui<'_>, snapshot: &Snapshot, today: NaiveDate) {
        crate::desktop::panel(ui).children(|ui| {
            let total = snapshot.recent.len();
            ui.row().w_fill().items_center().flex_wrap().gap(8).children(|ui| {
                ui.text("明细").font_semibold();
                ui.text(format!("当前筛选共 {total} 条，按时间排序")).text_sm().muted();
                ui.spacer();
                let mut latest_first = !self.oldest_first;
                if ui
                    .segmented(&mut latest_first)
                    .small()
                    .aria_label("明细排序")
                    .children(|group| {
                        group.item(true, "最新在前");
                        group.item(false, "最早在前");
                    })
                {
                    self.oldest_first = !latest_first;
                }
            });
            let mut export = false;
            ui.row().w_fill().items_center().flex_wrap().gap(8).children(|ui| {
                ui.text_input(&mut self.export_path)
                    .aria_label("CSV 导出路径")
                    .placeholder("CSV 完整路径，例如 /Users/me/usage.csv")
                    .w_fill();
                if ui.button("导出 CSV").icon(Icon::Download).outline().small().clicked() {
                    export = true;
                }
            });
            if export {
                self.export_csv(today);
                ui.request_repaint();
            }
            let rows: Vec<u32> = if self.oldest_first {
                snapshot.recent.iter().rev().take(20).copied().collect()
            } else {
                snapshot.recent.iter().take(20).copied().collect()
            };
            if rows.is_empty() {
                ui.text("当前筛选下没有记录").text_sm().muted();
                return;
            }
            for (n, &idx) in rows.iter().enumerate() {
                if n > 0 {
                    ui.separator();
                }
                if let Some(row) = model::row_at(&self.external, &self.internal, idx) {
                    detail_row(ui, row);
                }
            }
            if total > rows.len() {
                ui.text(format!(
                    "已显示最近 {} 条，共 {} 条；完整数据可在「请求日志」查看或导出 CSV。",
                    rows.len(),
                    total
                ))
                .text_sm()
                .muted();
            }
        });
    }

    /// 请求日志只读浮窗：复用当前快照与原始 Row，超过 20 行时在只读文本域内滚动。
    fn request_log(&self, ui: &mut Ui<'_>, snapshot: &Snapshot) {
        if !ui.is_dialog_open(REQUEST_LOG_DIALOG) {
            return;
        }
        let mut text = snapshot.log_text(&self.external, &self.internal, self.oldest_first);
        let total = snapshot.totals.rows;
        let shown = snapshot.recent.len();
        let order = if self.oldest_first { "最早在前" } else { "最新在前" };
        let height = (ui.window_size().1 - 200.).clamp(160., 317.);
        let mut copied = false;
        let mut close = false;
        let _ = ui.dialog(REQUEST_LOG_DIALOG).title("请求日志").children(|ui| {
            ui.text(format!("当前筛选共 {total} 条，{order}；只读，可选中复制或复制全部。"))
                .text_sm()
                .muted()
                .w_fill();
            ui.textarea(&mut text)
                .mono()
                .no_wrap()
                .read_only()
                .h(height)
                .aria_label("请求日志内容");
            if total > shown {
                ui.text(format!("已显示最近 {shown} 条，共 {total} 条；完整数据请导出 CSV。"))
                    .text_sm()
                    .muted()
                    .w_fill();
            }
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                if ui.button("复制全部").icon(Icon::Copy).outline().small().clicked() {
                    copied = true;
                }
                ui.spacer();
                if ui.button("关闭").small().outline().clicked() {
                    close = true;
                }
            });
        });
        if copied {
            ui.copy_text(&text);
            ui.toast("已复制请求日志").success();
        }
        if close {
            ui.close_dialog(REQUEST_LOG_DIALOG);
        }
    }

    fn export_csv(&mut self, today: NaiveDate) {
        let path = self.export_path.trim().to_owned();
        if path.is_empty() {
            self.notice = "请先填写 CSV 导出路径。".into();
            self.notice_error = true;
            return;
        }
        let picked = model::collect_filtered(&self.external, &self.internal, &self.filter, today);
        match save_csv(&path, &picked, &self.external, &self.internal) {
            Ok(()) => {
                self.notice = format!("已导出 {} 条记录到 {}", picked.len(), path);
                self.notice_error = false;
            }
            Err(err) => {
                self.notice = format!("导出失败：{err}");
                self.notice_error = true;
            }
        }
    }
}

fn warning_summary(warnings: &[String]) -> String {
    if warnings.is_empty() {
        return String::new();
    }
    let mut text = warnings.iter().take(3).cloned().collect::<Vec<_>>().join("；");
    if warnings.len() > 3 {
        text.push_str(&format!("；另有 {} 条提示", warnings.len() - 3));
    }
    text
}

fn to_cpui(date: Option<NaiveDate>) -> Option<cpui::Date> {
    date.and_then(|date| cpui::Date::new(date.year(), date.month() as u8, date.day() as u8))
}

fn from_cpui(date: Option<cpui::Date>) -> Option<NaiveDate> {
    date.and_then(|date| NaiveDate::from_ymd_opt(date.year(), date.month() as u32, date.day() as u32))
}

/// 逐行流式写入，避免为十万行一次性拼接大字符串。
fn save_csv(path: &str, picked: &[u32], external: &[Row], internal: &[Row]) -> Result<(), String> {
    let path = Path::new(path.trim());
    if !path.is_absolute() || path.extension().is_none_or(|ext| ext != "csv") {
        return Err("请填写以 .csv 结尾的完整路径".into());
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| e.to_string())?;
    let mut writer = BufWriter::new(&mut file);
    writer.write_all(model::CSV_HEADER.as_bytes()).map_err(|e| e.to_string())?;
    writer.write_all(b"\n").map_err(|e| e.to_string())?;
    for idx in picked {
        if let Some(row) = model::row_at(external, internal, *idx) {
            let line = model::csv_line(row);
            writer.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
            writer.write_all(b"\n").map_err(|e| e.to_string())?;
        }
    }
    writer.flush().map_err(|e| e.to_string())?;
    drop(writer);
    file.sync_all().map_err(|e| e.to_string())
}

fn loading_panel(ui: &mut Ui<'_>, text: &str) {
    crate::desktop::panel(ui).children(|ui| {
        ui.row().w_fill().items_center().gap(8).children(|ui| {
            ui.spinner();
            ui.text(text).text_sm().muted();
        });
    });
}

/// 缓存两个口径的说明：主数字是缓存读取 ÷ 全部 Token，副标题命中率分母是全部输入 Token。
const CACHE_TIP: &str = "缓存占比 = 缓存读取 ÷ 全部 Token；命中率 = 缓存读取 ÷ 全部输入 Token（含缓存读取与写入）";
const OUTCOME_TIP: &str = "成功率 = 成功 ÷ 已知终态（成功 + 取消 + 失败）；状态未知的记录单列且不计入分母";

fn kpi_card(ui: &mut Ui<'_>, title: &str, value: &str, sub: &str, tip: &str) {
    crate::desktop::panel(ui).p(10).gap(3).children(|ui| {
        let title_text = ui.text(title).text_sm().muted().truncate().w_fill();
        if tip.is_empty() { drop(title_text); } else { title_text.tooltip(tip); }
        let value_text = ui.text(value).font_semibold().text_size(20).tabular_nums(true).truncate().w_fill();
        if tip.is_empty() { drop(value_text); } else { value_text.tooltip(tip); }
        let sub_text = ui.text(sub).text_sm().muted().truncate().w_fill();
        if tip.is_empty() { drop(sub_text); } else { sub_text.tooltip(tip); }
    });
}

fn metric_tile(ui: &mut Ui<'_>, label: &str, value: &str, sub: &str, tip: &str) {
    ui.column().w_fill().gap(2).children(|ui| {
        let label_text = ui.text(label).text_sm().muted().truncate().w_fill();
        if tip.is_empty() { drop(label_text); } else { label_text.tooltip(tip); }
        let value_text = ui.text(value).font_semibold().text_size(17).tabular_nums(true).truncate().w_fill();
        if tip.is_empty() { drop(value_text); } else { value_text.tooltip(tip); }
        let sub_text = ui.text(sub).text_sm().muted().truncate().w_fill();
        if tip.is_empty() { drop(sub_text); } else { sub_text.tooltip(tip); }
    });
}

fn cost_partial(totals: &Totals) -> bool {
    totals.rows > 0 && totals.cost_known > 0 && totals.cost_known < totals.rows
}

fn cost_text(totals: &Totals, empty_hint: &str) -> (String, String) {
    if totals.rows == 0 {
        ("—".into(), empty_hint.into())
    } else if totals.cost_known == 0 {
        ("—".into(), format!("{} 条记录均未提供费用", totals.rows))
    } else if totals.cost_known < totals.rows {
        (
            model::money(totals.cost),
            format!("仅 {} / {} 条记录提供费用", totals.cost_known, totals.rows),
        )
    } else {
        (model::money(totals.cost), format!("{} 条记录均有费用", totals.rows))
    }
}

fn outcome_text(totals: &Totals, empty_hint: &str) -> (String, String) {
    if totals.rows == 0 {
        ("—".into(), empty_hint.into())
    } else if totals.known_outcomes() == 0 {
        ("—".into(), format!("{} 条记录状态均未提供", totals.rows))
    } else {
        let rate = totals.success_rate().map(model::percent).unwrap_or_else(|| "—".into());
        let sub = if totals.unknown_outcomes() == 0 {
            format!("成功 {} · 取消 {} · 失败 {}", totals.success, totals.cancelled, totals.failed)
        } else {
            format!(
                "成功 {} · 取消 {} · 失败 {} · 未知 {}",
                totals.success,
                totals.cancelled,
                totals.failed,
                totals.unknown_outcomes()
            )
        };
        (rate, sub)
    }
}

fn request_text(totals: &Totals, empty_hint: &str) -> (String, String) {
    if totals.rows == 0 {
        ("—".into(), empty_hint.into())
    } else if totals.requests_known == 0 {
        ("—".into(), format!("{} 条记录均未提供请求数", totals.rows))
    } else if totals.requests_known < totals.rows {
        (
            format!("{} *", model::count(totals.requests)),
            format!("仅 {} / {} 条记录提供请求数", totals.requests_known, totals.rows),
        )
    } else {
        (model::count(totals.requests), format!("{} 条记录均有请求数", totals.rows))
    }
}

/// 今日概览：固定展示今天的汇总与缺失状态，不受日期预设影响；四列与下方 KPI 对齐，
/// 今日记录数已并入请求提示，不再单列。
fn today_card(ui: &mut Ui<'_>, today: &Totals) {
    let narrow = ui.window_size().0 < 990.;
    crate::desktop::panel(ui).p(10).gap(8).children(|ui| {
        ui.row().w_fill().items_center().flex_wrap().gap(8).children(|ui| {
            ui.text("今日概览").font_semibold();
            ui.text(format!(
                "{} · 固定今天，只受来源/模型/智能体筛选影响",
                Local::now().format("%Y-%m-%d")
            ))
            .text_sm()
            .muted();
        });
        ui.grid_cols(if narrow { 2 } else { 4 }).gap(10).children(|ui| {
            let (token_value, token_sub) = if today.rows == 0 {
                ("—".to_owned(), "今日暂无记录".to_owned())
            } else if today.total() == 0 {
                ("0".to_owned(), format!("今日 {} 条记录 Token 为 0", today.rows))
            } else {
                (model::compact(today.total()), "净输入 + 缓存读写 + 输出".to_owned())
            };
            metric_tile(ui, "今日 Token", &token_value, &token_sub, "");
            let (requests, requests_sub) = request_text(today, "今日暂无记录");
            metric_tile(ui, "今日请求数", &requests, &requests_sub, "");
            let (rate, rate_sub) = outcome_text(today, "今日暂无记录");
            metric_tile(ui, "今日成功率", &rate, &rate_sub, OUTCOME_TIP);
            let (cost, cost_sub) = cost_text(today, "今日暂无记录");
            let cost_title = if cost_partial(today) { "今日已知费用" } else { "今日费用" };
            metric_tile(ui, cost_title, &cost, &cost_sub, "");
            let (cache, cache_sub) = match (today.cache_share(), today.cache_hit()) {
                (Some(share), Some(hit)) => (
                    model::percent(share),
                    format!("命中率 {}", model::percent(hit)),
                ),
                _ if today.rows == 0 => ("—".into(), "今日暂无记录".into()),
                _ => ("—".into(), "今日无 Token 记录".into()),
            };
            metric_tile(ui, "今日缓存占比", &cache, &cache_sub, CACHE_TIP);
        });
    });
}

fn cards(ui: &mut Ui<'_>, totals: &Totals) {
    let narrow = ui.window_size().0 < 990.;
    ui.grid_cols(if narrow { 2 } else { 4 }).gap(10).children(|ui| {
        let token_sub = if totals.total() == 0 {
            format!("筛选命中 {} 条记录，Token 均为 0", totals.rows)
        } else if totals.undated > 0 {
            format!("含 {} 条无时间戳旧记录", totals.undated)
        } else {
            "净输入 + 缓存读写 + 输出".into()
        };
        kpi_card(ui, "总 Token", &model::compact(totals.total()), &token_sub, "");
        let (requests, requests_sub) = request_text(totals, "当前筛选暂无记录");
        kpi_card(ui, "总请求数", &requests, &requests_sub, "");
        let (rate, rate_sub) = outcome_text(totals, "当前筛选暂无记录");
        kpi_card(ui, "成功率", &rate, &rate_sub, OUTCOME_TIP);
        let (cost, cost_sub) = cost_text(totals, "当前筛选暂无记录");
        let cost_title = if cost_partial(totals) { "已知费用" } else { "总费用" };
        kpi_card(ui, cost_title, &cost, &cost_sub, "");
        let (cache, cache_sub) = match (totals.cache_share(), totals.cache_hit()) {
            (Some(share), Some(hit)) => (
                model::percent(share),
                format!("命中率 {}", model::percent(hit)),
            ),
            _ => ("—".into(), "暂无 Token 记录".into()),
        };
        kpi_card(ui, "缓存占比", &cache, &cache_sub, CACHE_TIP);
    });
}

fn donut_legend(ui: &mut Ui<'_>, dim: DonutDim, breakdown: &Breakdown) {
    let t = ui.theme();
    for (i, item) in breakdown.items.iter().enumerate() {
        let color = charts::slice_color(&t, dim, i, &item.label);
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            ui.column().w(8).h(8).rounded(4).bg(color).children(|_| {});
            ui.text(&item.label).text_sm().truncate().w_fill();
            ui.text(model::compact(item.value)).text_sm().tabular_nums(true);
            ui.column().w(44.).children(|ui| {
                ui.text(model::percent(breakdown.share(item.value)))
                    .text_sm()
                    .muted()
                    .truncate()
                    .w_fill();
            });
        });
    }
}

fn heat_content(ui: &mut Ui<'_>, heat: &Heatmap) {
    ui.row().w_fill().items_center().flex_wrap().gap(8).children(|ui| {
        ui.text("近 12 个月活跃").font_semibold();
        ui.text(format!(
            "活跃 {} 天 · 连续活跃 {} 天 · 最长 {} 天",
            heat.active_days, heat.current_streak, heat.longest_streak
        ))
        .text_sm()
        .muted();
    });
    charts::heatmap(ui, heat);
}

fn hourly_content(ui: &mut Ui<'_>, hours: &[u64; 24]) {
    ui.row().w_fill().items_center().flex_wrap().gap(8).children(|ui| {
        ui.text("24 小时分布").font_semibold();
        ui.text("按本地时间、当前筛选范围统计 · 强调色柱为最忙小时，淡色带为最忙连续 9 小时")
            .text_sm()
            .muted();
    });
    charts::hourly(ui, hours);
}

fn detail_row(ui: &mut Ui<'_>, row: &Row) {
    ui.column().w_fill().gap(4).children(|ui| {
        ui.row().w_fill().items_center().flex_wrap().gap(6).children(|ui| {
            let badge = ui.badge(model::source_label(row.local));
            if row.local {
                badge.primary();
            } else {
                badge.tone(Tone::Neutral);
            }
            let tone = match row.outcome {
                Some(Outcome::Success) => Tone::Success,
                Some(Outcome::Cancelled) => Tone::Warning,
                Some(Outcome::Failed) => Tone::Danger,
                None => Tone::Neutral,
            };
            ui.badge(model::outcome_label(row.outcome)).tone(tone);
            ui.text(model::agent_label(&row.agent)).text_sm().font_semibold();
            ui.text(model::model_label(&row.model)).text_sm().muted().truncate();
            ui.text(model::project_label(&row.project)).text_sm().muted().truncate();
            ui.spacer();
            ui.text(model::format_time(row.ts)).text_sm().muted();
        });
        ui.row().w_fill().items_center().flex_wrap().gap(10).children(|ui| {
            ui.text(format!("{} Token", model::count(row.total()))).text_sm().tabular_nums(true);
            ui.text(format!(
                "净输入 {} · 读 {} · 写 {} · 输出 {}",
                model::count(row.input),
                model::count(row.read),
                model::count(row.write),
                model::count(row.output)
            ))
            .text_sm()
            .muted();
            ui.spacer();
            ui.text(match row.elapsed_ms {
                Some(ms) => format!("耗时 {:.1} 秒", ms as f64 / 1000.),
                None => "耗时未提供".into(),
            })
            .text_sm()
            .muted();
            ui.text(match row.requests {
                Some(value) => format!("{} 次请求", model::count(value)),
                None => "请求数未提供".into(),
            })
            .text_sm()
            .muted();
            ui.text(match row.cost.filter(|cost| cost.is_finite()) {
                Some(cost) => model::money(cost),
                None => "费用未提供".into(),
            })
            .text_sm()
            .muted();
        });
    });
}

#[cfg(test)]
mod tests {
    use super::model::*;
    use super::*;
    use chrono::TimeZone;
    use cpui::accesskit::{Node, Rect, Role};
    use cpui::{App, Context, Offscreen, Theme};
    use std::time::{Duration, Instant};

    fn date(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    fn row(ts: i64, agent: &str, model: &str, project: &str) -> Row {
        Row {
            ts,
            agent: agent.into(),
            model: model.into(),
            project: project.into(),
            ..Default::default()
        }
    }

    #[test]
    fn filters_cache_rates_and_missing_sources() {
        let today = date(2024, 3, 10);
        let stamp = Local.with_ymd_and_hms(2024, 3, 10, 9, 30, 0).unwrap().timestamp();
        let mut local = row(stamp, "pi", "model-a", "demo");
        local.input = 50;
        local.read = 50;
        local.output = 50;
        local.local = true;
        let mut log = row(stamp, "", "", "");
        log.input = 10;
        log.write = 10;
        log.cost = Some(1.5);
        log.requests = Some(2);
        let mut old = row(stamp, "codex", "model-b", "demo");
        old.output = 7;
        log.local = false;
        // 无时间戳旧记录实际含 7 token，使「全部」区间独立预期为 150 + 20 + 7 + 7 = 184。
        let mut undated = row(0, "codex", "model-b", "demo");
        undated.input = 7;

        let (all, options) = build(&[log.clone(), old.clone(), undated.clone()], &[local.clone()], &Filter::default(), today);
        // 默认 30 天范围排除无时间戳旧记录
        assert_eq!(all.totals.rows, 3);
        assert_eq!(all.totals.undated, 0);
        assert_eq!(all.totals.total(), 150 + 20 + 7);
        assert_eq!(all.totals.cost_known, 1);
        assert_eq!(all.totals.requests_known, 1);
        // Kettu 来自缓存 = read / 全部 Token；CC Switch 命中率 = read / 含缓存输入
        let share = all.totals.cache_share().unwrap();
        let hit = all.totals.cache_hit().unwrap();
        assert!((share - 50.0 / 177.0).abs() < 1e-9);
        assert!((hit - 50.0 / 120.0).abs() < 1e-9);
        assert_ne!(format!("{share:.4}"), format!("{hit:.4}"));
        // 选项从全部数据收集，含未标注智能体/模型
        assert_eq!(options.agents, vec!["codex", "pi"]);
        assert!(options.unknown_agent && options.unknown_model);

        let all_range = Filter { preset: Preset::All, ..Filter::default() };
        let (everything, _) = build(&[log.clone(), old.clone(), undated.clone()], &[local.clone()], &all_range, today);
        assert_eq!(everything.totals.rows, 4);
        assert_eq!(everything.totals.undated, 1);
        assert_eq!(everything.totals.total(), 184);

        let mut local_only = Filter::default();
        local_only.source = Source::Local;
        let (only_local, _) = build(&[log.clone()], &[local.clone()], &local_only, today);
        assert_eq!(only_local.totals.rows, 1);
        assert_eq!(only_local.by_agent.items[0].label, "pi");

        let mut unknown = Filter::default();
        unknown.agent = UNKNOWN.into();
        unknown.model = UNKNOWN.into();
        let (blank, _) = build(&[log.clone()], &[local.clone()], &unknown, today);
        assert_eq!(blank.totals.rows, 1);
        assert_eq!(blank.by_model.items[0].label, "未标注模型");

        // 筛选不存在的选项时不匹配任何记录
        let mut missing = Filter::default();
        missing.model = "nope".into();
        let (none, _) = build(&[log], &[local], &missing, today);
        assert_eq!(none.totals.rows, 0);
    }

    #[test]
    fn today_hourly_trend_heat_streaks_and_custom_range() {
        let today = date(2024, 3, 10);
        let at = |day: u32, hour: u32| {
            Local.with_ymd_and_hms(2024, 3, day, hour, 0, 0).unwrap().timestamp()
        };
        let mut a = row(at(10, 9), "pi", "m1", "p");
        a.input = 10;
        let mut b = row(at(10, 14), "codex", "m2", "p");
        b.output = 30;
        b.cost = Some(0.25);
        b.requests = Some(3);
        let mut yesterday = row(at(9, 23), "pi", "m1", "p");
        yesterday.input = 5;
        let mut gap = row(at(7, 10), "claude", "m3", "q");
        gap.read = 8;

        let external = vec![a, b];
        let internal = vec![yesterday, gap];
        let today_filter = Filter { preset: Preset::Today, ..Filter::default() };
        let (snap, _) = build(&external, &internal, &today_filter, today);
        // 今天预设：趋势按小时，固定 24 桶
        assert_eq!(snap.trend.granularity, Granularity::Hour);
        assert_eq!(snap.trend.buckets.len(), 24);
        assert_eq!(snap.trend.agents, vec!["codex", "pi"]);
        assert_eq!(snap.trend.buckets[9].total(), 10);
        assert_eq!(snap.trend.buckets[14].total(), 30);
        assert_eq!(snap.trend.buckets[9].values[1], 10);
        assert_eq!(snap.trend.buckets[14].values[0], 30);
        // 今日概览与热力图不受今天预设影响，仍包含昨日与更早记录
        assert_eq!(snap.today.rows, 2);
        assert_eq!(snap.hourly[9], 10);
        assert_eq!(snap.hourly[14], 30);
        assert_eq!(snap.totals.rows, 2);
        // 热力图：3/10、3/9、3/7 活跃，当前连续 2 天，最长 2 天
        let heat = &snap.heat;
        assert_eq!(heat.active_days, 3);
        assert_eq!(heat.current_streak, 2);
        assert_eq!(heat.longest_streak, 2);
        let idx = |d: NaiveDate| (d - heat.start).num_days() as usize;
        let cell_today = heat.cells[idx(today)];
        assert_eq!(cell_today.rows, 2);
        assert_eq!(cell_today.tokens, 40);
        assert_eq!(cell_today.cost_known, 1);
        assert_eq!(cell_today.requests, 3);
        let cell_yesterday = heat.cells[idx(date(2024, 3, 9))];
        assert_eq!(cell_yesterday.tokens, 5);
        assert_eq!(cell_yesterday.cost_known, 0);
        // 热力图默认不包含无来源旧记录
        assert_eq!(heat.cells[idx(date(2024, 3, 7))].tokens, 8);

        // 自定义区间（反向输入会自动交换）：3/7–3/9 只含昨日与 3/7
        let custom = Filter {
            preset: Preset::Custom,
            from: Some(date(2024, 3, 9)),
            to: Some(date(2024, 3, 7)),
            ..Filter::default()
        };
        let (range_snap, _) = build(&external, &internal, &custom, today);
        assert_eq!(range_snap.totals.rows, 2);
        assert_eq!(range_snap.trend.granularity, Granularity::Day);
        assert_eq!(range_snap.trend.buckets.len(), 3);
        assert_eq!(range_snap.trend.buckets[0].total(), 8);
        assert_eq!(range_snap.trend.buckets[2].total(), 5);
        // 今日概览固定按今天统计，独立于日期筛选；反向区间 3/7–3/9 仍有今天（3/10）的 2 条记录。
        assert_eq!(range_snap.today.rows, 2);
        assert_eq!(range_snap.today.total(), 40);
    }

    #[test]
    fn csv_escapes_formula_injection_and_keeps_unknown_empty() {
        let mut risky = row(0, "=SUM(A1:A2)", "+cmd", "@project");
        risky.input = 1;
        risky.output = 2;
        let line = csv_line(&risky);
        assert!(line.contains("'=SUM(A1:A2)"), "公式应前置单引号：{line}");
        assert!(line.contains("'+cmd"));
        assert!(line.contains("'@project"));
        // ts=0 无时间戳记录时间列标注为未知且时间戳为 0
        assert!(line.starts_with("时间未知,0,"));
        // 费用/请求/耗时/状态缺失时留空，不写 0
        assert!(line.ends_with(",3,,,,"), "缺失字段应留空：{line}");

        let mut quoted = row(0, "a\"b", "-1+2,3", "");
        quoted.cost = Some(1.5);
        quoted.requests = Some(4);
        quoted.elapsed_ms = Some(1250);
        quoted.outcome = Some(Outcome::Cancelled);
        let line = csv_line(&quoted);
        assert!(line.contains("\"a\"\"b\""), "引号字段需双写转义：{line}");
        assert!(line.contains("\"'-1+2,3\""), "含逗号字段需加引号：{line}");
        assert!(line.ends_with(",4,1.500000,1250,已取消"), "总耗时与状态列应写在末尾：{line}");
        assert!(CSV_HEADER.ends_with(",总耗时ms,状态"), "表头缺耗时或状态列：{CSV_HEADER}");

        // 空字段走未标注文案，与公式前缀处理互不影响。
        let unknown = row(0, "", "", "");
        let line = csv_line(&unknown);
        assert!(line.contains("未标注智能体"), "空智能体应标注未标注：{line}");
        assert!(line.contains("未标注模型"), "空模型应标注未标注：{line}");
        assert!(line.contains("未指定项目"), "空项目应标注未指定：{line}");
    }

    #[test]
    fn old_cache_rows_missing_elapsed_ms_deserialize_as_none() {
        let old: Row = serde_json::from_str(
            r#"{"ts":1,"agent":"pi","model":"m","project":"p","input":1,"output":2,"read":0,"write":0,"cost":null,"requests":null,"local":false}"#,
        )
        .unwrap();
        assert_eq!(old.elapsed_ms, None);
        assert_eq!(old.outcome, None, "旧缓存缺状态字段应按未知加载");
        assert!(csv_line(&old).ends_with(",3,,,,"));
        let mut timed = old;
        timed.elapsed_ms = Some(2500);
        assert!(csv_line(&timed).ends_with(",2500,"));
        timed.outcome = Some(Outcome::Failed);
        let back: Row = serde_json::from_str(&serde_json::to_string(&timed).unwrap()).unwrap();
        assert_eq!(back.outcome, Some(Outcome::Failed));
    }

    #[test]
    fn outcomes_count_known_terminals_and_unknown_separately_from_success_rate() {
        let today = date(2024, 3, 10);
        let stamp = Local.with_ymd_and_hms(2024, 3, 10, 9, 0, 0).unwrap().timestamp();
        let mut success_a = row(stamp, "pi", "m", "p");
        success_a.local = true;
        success_a.outcome = Some(Outcome::Success);
        let mut success_b = row(stamp, "pi", "m", "p");
        success_b.local = true;
        success_b.outcome = Some(Outcome::Success);
        let mut cancelled = row(stamp, "pi", "m", "p");
        cancelled.local = true;
        cancelled.outcome = Some(Outcome::Cancelled);
        let mut failed = row(stamp, "pi", "m", "p");
        failed.local = true;
        failed.outcome = Some(Outcome::Failed);
        // 外部日志没有可靠结束语义：两条均保持未知，不得计入成功率分母。
        let unknown_a = row(stamp, "claude", "m", "p");
        let unknown_b = row(stamp, "codex", "m", "p");

        let (snap, _) = build(
            &[unknown_a.clone(), unknown_b.clone()],
            &[success_a, success_b, cancelled, failed],
            &Filter::default(),
            today,
        );
        assert_eq!(snap.totals.rows, 6);
        assert_eq!(snap.totals.success, 2);
        assert_eq!(snap.totals.cancelled, 1);
        assert_eq!(snap.totals.failed, 1);
        assert_eq!(snap.totals.known_outcomes(), 4);
        assert_eq!(snap.totals.unknown_outcomes(), 2);
        assert_eq!(snap.totals.success_rate(), Some(0.5));
        assert_ne!(snap.totals.success_rate(), Some(2.0 / 6.0));
        assert_eq!(snap.today.success_rate(), Some(0.5));
        assert_eq!(snap.today.unknown_outcomes(), 2);

        // 全部未知时不给成功率，未知数单列。
        let (unknown_only, _) = build(&[unknown_a, unknown_b], &[], &Filter::default(), today);
        assert_eq!(unknown_only.totals.unknown_outcomes(), 2);
        assert_eq!(unknown_only.totals.known_outcomes(), 0);
        assert_eq!(unknown_only.totals.success_rate(), None);
    }

    #[test]
    fn options_avoid_duplicate_groups_and_breakdown_keeps_total() {
        let today = date(2024, 3, 10);
        let stamp = Local.with_ymd_and_hms(2024, 3, 10, 8, 0, 0).unwrap().timestamp();
        let mut rows = Vec::new();
        for (i, name) in ["a", "b", "c", "d", "e", "f", "g", "h"].iter().enumerate() {
            let mut r = row(stamp, "pi", name, "proj");
            r.input = (i as u64 + 1) * 10;
            rows.push(r);
        }
        let (snap, options) = build(&rows, &[], &Filter::default(), today);
        // 选项去重且完整
        assert_eq!(options.agents, vec!["pi"]);
        assert_eq!(options.models.len(), 8);
        // 前 6 项单独列出，其余合并为「其他」，总 Token 不变
        assert_eq!(snap.by_model.items.len(), 7);
        assert_eq!(snap.by_model.items.last().unwrap().label, "其他");
        let sum: u64 = snap.by_model.items.iter().map(|item| item.value).sum();
        assert_eq!(sum, snap.totals.total());
        // Token 构成四项之和与总量一致
        let token_sum: u64 = snap.by_token.items.iter().map(|item| item.value).sum();
        assert_eq!(token_sum, snap.totals.total());
    }

    struct UsageScreen {
        dashboard: Dashboard,
        assistant: crate::ai::Assistant,
    }

    impl App for UsageScreen {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            // 复刻桌面 842×550 窄窗主内容：182 侧栏占位 + 分隔线 + 宿主标题行 + 滚动视口，不读真实数据。
            let dashboard = &mut self.dashboard;
            let assistant = &self.assistant;
            ui.row().fill().gap(0).children(|ui| {
                ui.column().w(182.).h_fill().children(|_| {});
                ui.column().w(1.).h_fill().children(|_| {});
                ui.column().fill().px(14).pb(16).gap(14).children(|ui| {
                    ui.row().w_fill().pt(18).items_center().gap(10).children(|ui| {
                        ui.title("用量统计");
                        dashboard.header_bar(ui, assistant);
                    });
                    ui.scroll().fill().gap(14).px(4).pt(3).pb(24).scrollbar_gutter().children(|ui| {
                        dashboard.ui(ui, assistant);
                    });
                });
            });
        }
    }

    fn usage_text(ctx: &Context) -> String {
        ctx.accessibility()
            .nodes
            .iter()
            .filter_map(|(_, node)| node.value().or_else(|| node.label()).or_else(|| node.placeholder()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn find_rect(ctx: &Context, role: Role, pick: impl Fn(&Node) -> bool, what: &str) -> Rect {
        let nodes = ctx.accessibility().nodes;
        for (_, node) in &nodes {
            if node.role() == role && pick(node) {
                if let Some(rect) = node.bounds() {
                    return rect;
                }
            }
        }
        let dump: Vec<(Role, Option<String>)> = nodes
            .iter()
            .map(|(_, node)| (node.role(), node.label().map(str::to_owned)))
            .collect();
        panic!("未找到 {what}，当前控件：{dump:?}");
    }

    /// 真实鼠标按下/松开，不经过无障碍 Action。
    fn mouse_click(
        ctx: &mut Context,
        target: &mut Offscreen,
        screen: &mut UsageScreen,
        rect: Rect,
        what: &str,
    ) {
        assert!(
            rect.x0 >= 0. && rect.x1 <= 842. && rect.y0 >= 0. && rect.y1 <= 550.,
            "{what} 应位于 842×550 视口内，实际 {rect:?}"
        );
        let (x, y) = (((rect.x0 + rect.x1) / 2.) as f32, ((rect.y0 + rect.y1) / 2.) as f32);
        ctx.input.pointer = Some((x, y));
        ctx.frame(target, screen);
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, screen);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(target, screen);
    }

    fn settle(ctx: &mut Context, target: &mut Offscreen, screen: &mut UsageScreen) {
        let started = Instant::now();
        loop {
            ctx.frame(target, screen);
            let today = Local::now().date_naive();
            let desired = screen.dashboard.desired_key(today);
            if screen.dashboard.snapshot_key.as_ref() == Some(&desired) {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "等待用量汇总超时");
            std::thread::sleep(Duration::from_millis(10));
        }
        ctx.frame(target, screen);
    }

    /// 真实鼠标点击下拉框并选择弹出层选项。
    fn choose_by_mouse(
        ctx: &mut Context,
        target: &mut Offscreen,
        screen: &mut UsageScreen,
        current: &str,
        option: &str,
    ) {
        let combo = find_rect(ctx, Role::ComboBox, |n| n.value() == Some(current), &format!("下拉框 {current:?}"));
        mouse_click(ctx, target, screen, combo, &format!("下拉框 {current:?}"));
        ctx.frame(target, screen);
        let item = find_rect(ctx, Role::ListBoxOption, |n| n.label() == Some(option), &format!("下拉选项 {option:?}"));
        mouse_click(ctx, target, screen, item, &format!("下拉选项 {option:?}"));
        settle(ctx, target, screen);
        let shown: Vec<Option<String>> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == Role::ComboBox)
            .map(|(_, node)| node.value().map(str::to_owned))
            .collect();
        assert!(shown.iter().any(|value| value.as_deref() == Some(option)), "下拉框未切换到 {option:?}：{shown:?}");
    }

    fn save_png(target: &Offscreen, path: &std::path::Path) {
        let snap = target.snapshot();
        let rgba: Vec<_> = snap
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        std::fs::write(path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
    }

    fn button_rect(ctx: &Context, label: &str) -> Rect {
        find_rect(
            ctx,
            Role::Button,
            |node| node.label() == Some(label) || node.value() == Some(label),
            &format!("按钮 {label:?}"),
        )
    }

    #[test]
    fn outcome_kpi_detail_and_request_log_dialog_reuse_rows_with_scroll_and_copy() {
        let shots = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase13");
        std::fs::create_dir_all(&shots).unwrap();
        for (name, theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
            let now = Local::now().timestamp();
            let at = |minute: i64| now - (60 - minute) * 60;
            let mut external = Vec::new();
            let mut internal = Vec::new();
            // 30 条交错时间：外部 14 条状态未知，内部 16 条为成功 8 / 取消 4 / 失败 4。
            for i in 0..16 {
                let mut r = row(at(i * 2), "pi", &format!("local-{i:02}"), "demo");
                r.input = 20 + i as u64;
                r.output = 8;
                r.elapsed_ms = Some(1500);
                r.local = true;
                r.outcome = Some(match i {
                    0..8 => Outcome::Success,
                    8..12 => Outcome::Cancelled,
                    _ => Outcome::Failed,
                });
                internal.push(r);
            }
            for i in 0..14 {
                let mut r = row(at(i * 2 + 1), "claude", &format!("ext-{i:02}"), "demo");
                r.input = 10 + i as u64;
                r.output = 5;
                external.push(r);
            }
            let mut dashboard = Dashboard::default();
            dashboard.entered = true;
            dashboard.loaded = true;
            dashboard.data_rev = 1;
            dashboard.external = Arc::new(external);
            dashboard.internal = Arc::new(internal);
            let mut screen = UsageScreen { dashboard, assistant: crate::ai::Assistant::default() };
            let mut ctx = Context::new(Theme { motion: 0.0, ..theme });
            let mut target = Offscreen::new(842., 550., 1.).unwrap();
            settle(&mut ctx, &mut target, &mut screen);

            let text = usage_text(&ctx);
            assert!(text.contains("成功率"), "{name}: 缺少成功率 KPI：{text}");
            assert!(text.contains("50.0%"), "{name}: 成功率应以已知终态为分母：{text}");
            assert!(text.contains("成功 8 · 取消 4 · 失败 4 · 未知 14"), "{name}: 已知三态与未知应分列：{text}");
            assert!(
                text.contains("已取消") && text.contains("失败") && text.contains("未提供"),
                "{name}: 明细应显示三态与未知：{text}"
            );
            let overflow: Vec<_> = ctx
                .accessibility()
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let rect = node.bounds()?;
                    (rect.x0 < -0.5 || rect.x1 > 842.5).then(|| (node.role(), node.label().map(str::to_owned), rect))
                })
                .collect();
            assert!(overflow.is_empty(), "{name}: 842×550 下控件横向越界：{overflow:?}");

            // 打开请求日志：30 条记录超过明细 20 条上限，只读文本域限高滚动，可整段复制。
            let log_button = button_rect(&ctx, "请求日志");
            mouse_click(&mut ctx, &mut target, &mut screen, log_button, "请求日志按钮");
            ctx.frame(&mut target, &mut screen);
            ctx.frame(&mut target, &mut screen);
            let log_node = ctx
                .accessibility()
                .nodes
                .iter()
                .find(|(_, node)| node.role() == Role::MultilineTextInput)
                .map(|(_, node)| node.clone())
                .unwrap_or_else(|| panic!("{name}: 缺少请求日志只读文本域：\n{}", usage_text(&ctx)));
            let log = log_node.value().unwrap_or_default();
            assert!(log.starts_with(LOG_HEADER), "{name}: 请求日志应以表头开始：{log}");
            let lines: Vec<&str> = log.lines().collect();
            assert_eq!(lines.len(), 31, "{name}: 应列出 30 条记录与 1 行表头");
            assert!(lines.iter().skip(1).any(|line| line.contains("|未提供|")), "{name}: 外部状态应为未提供：{log}");
            assert!(lines.iter().skip(1).any(|line| line.contains("|成功|")), "{name}: 缺少成功行：{log}");
            assert!(lines.iter().skip(1).any(|line| line.contains("|已取消|")), "{name}: 缺少已取消行：{log}");
            assert!(lines.iter().skip(1).any(|line| line.contains("|失败|")), "{name}: 缺少失败行：{log}");
            assert!(log_node.is_read_only(), "{name}: 请求日志应为只读文本域");
            let bounds = log_node.bounds().expect("请求日志文本域缺边界");
            assert!(bounds.y1 - bounds.y0 <= 320., "{name}: 请求日志应限高滚动，实际 {bounds:?}");
            assert!(
                bounds.x0 >= 0. && bounds.x1 <= 842. && bounds.y0 >= 0. && bounds.y1 <= 550.,
                "{name}: 请求日志越界 {bounds:?}"
            );
            let copy = button_rect(&ctx, "复制全部");
            assert!(copy.x0 >= 0. && copy.x1 <= 842. && copy.y0 >= 0. && copy.y1 <= 550., "{name}: 复制按钮越界 {copy:?}");
            save_png(&target, &shots.join(format!("dashboard-request-log-{name}.png")));

            let (x, y) = (((copy.x0 + copy.x1) / 2.) as f32, ((copy.y0 + copy.y1) / 2.) as f32);
            ctx.input.pointer = Some((x, y));
            ctx.frame(&mut target, &mut screen);
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut screen);
            ctx.input.down = false;
            ctx.input.released = true;
            let output = ctx.frame(&mut target, &mut screen);
            let copied = output.clipboard.expect("点击复制全部应写入剪贴板");
            assert_eq!(copied, log, "{name}: 复制内容应与只读日志一致");
            assert!(!copied.contains("/Users/") && !copied.contains("cwd"), "{name}: 请求日志不应暴露路径或命令：{copied}");
        }
    }

    #[test]
    fn usage_page_renders_and_mouse_filters_at_842x550() {
        let now = Local::now().timestamp();
        let mut external = row(now, "claude", "log-model", "cli-app");
        external.input = 20;
        external.output = 5;
        let mut internal = row(now, "pi", "local-model", "local-app");
        internal.input = 10;
        internal.read = 4;
        internal.write = 2;
        internal.output = 3;
        internal.local = true;
        let mut dashboard = Dashboard::default();
        // 直接注入合成记录并标记已进入/已加载，跳过日志扫描，不触碰真实数据。
        dashboard.entered = true;
        dashboard.loaded = true;
        dashboard.data_rev = 1;
        dashboard.external = Arc::new(vec![external]);
        dashboard.internal = Arc::new(vec![internal]);
        let mut screen = UsageScreen { dashboard, assistant: crate::ai::Assistant::default() };
        let mut theme = Theme::light();
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(842., 550., 1.).unwrap();
        settle(&mut ctx, &mut target, &mut screen);

        let text = usage_text(&ctx);
        assert!(text.contains("用量统计"), "缺少宿主页头标题：{text}");
        assert!(text.contains("刷新"), "缺少宿主页头刷新按钮：{text}");
        assert!(text.contains("2 条记录"), "缺少记录数：{text}");
        assert!(text.contains("命中率"), "缺少缓存命中率副标题：{text}");
        assert!(!text.contains("CC Switch") && !text.contains("Kettu"), "缓存口径不应面向用户出现参考项目名：{text}");
        assert!(text.contains("当前筛选共 2 条"), "缺少全部明细：{text}");
        assert!(text.contains("log-model") && text.contains("local-model"), "应同时展示两类记录：{text}");
        let overflow: Vec<_> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let rect = node.bounds()?;
                (rect.x0 < -0.5 || rect.x1 > 842.5).then(|| (node.role(), node.label().map(str::to_owned), rect))
            })
            .collect();
        assert!(overflow.is_empty(), "842×550 下控件横向越界：{overflow:?}");

        // 分段控件：真实鼠标切到「今天」
        let today_segment = find_rect(&ctx, Role::RadioButton, |n| n.label() == Some("今天"), "日期预设 今天");
        mouse_click(&mut ctx, &mut target, &mut screen, today_segment, "日期预设 今天");
        settle(&mut ctx, &mut target, &mut screen);
        assert_eq!(screen.dashboard.filter.preset, Preset::Today);
        assert!(usage_text(&ctx).contains("当前筛选共 2 条"));

        // 来源下拉：全部来源 -> CLI 日志
        choose_by_mouse(&mut ctx, &mut target, &mut screen, "全部来源", "CLI 日志");
        assert_eq!(screen.dashboard.filter.source, Source::Logs);
        let text = usage_text(&ctx);
        assert!(text.contains("当前筛选共 1 条"), "CLI 日志筛选后应只剩 1 条：{text}");
        assert!(text.contains("log-model") && !text.contains("local-model"), "来源筛选未生效：{text}");

        // 来源下拉切回全部来源
        choose_by_mouse(&mut ctx, &mut target, &mut screen, "CLI 日志", "全部来源");
        assert_eq!(screen.dashboard.filter.source, Source::All);
        assert!(usage_text(&ctx).contains("当前筛选共 2 条"));

        // 智能体下拉：全部智能体 -> pi
        choose_by_mouse(&mut ctx, &mut target, &mut screen, "全部智能体", "pi");
        assert_eq!(screen.dashboard.filter.agent, "pi");
        let text = usage_text(&ctx);
        assert!(text.contains("当前筛选共 1 条"), "智能体筛选后应只剩 1 条：{text}");
        assert!(text.contains("local-model") && !text.contains("log-model"), "智能体筛选未生效：{text}");
    }
}
