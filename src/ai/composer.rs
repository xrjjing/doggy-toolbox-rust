//! 输入面板只改当前会话；未发送的新对话和复核草稿都不入库。
use super::{Assistant, NativeSession, PROVIDERS, QueueUndo, Session, Settings, agent_icon, editor::{Editor, Selection}, pictures::Source, runtime};
use cpui::{Align, Color, FileDialog, Gradient, IconName as Icon, Key, Shortcut, Side, Theme, Ui};
use std::{sync::mpsc::{Receiver, TryRecvError}, time::Duration};
use rusqlite::Connection;

/// 设置页和会话共用同一种目录选择器。取消选择不改变输入。
pub(super) fn folder(ui: &mut Ui<'_>, key: impl std::hash::Hash + Copy, cwd: &mut String) -> bool {
    let mut changed = false;
    ui.row().w_fill().items_center().gap(6).children(|ui| {
        if let Some([path]) = ui.file_dialog_result(key) {
            *cwd = path.to_string_lossy().into_owned();
            changed = true;
        }
        changed |= ui
            .text_input(cwd)
            .small()
            .w_fill()
            .clearable()
            .placeholder("启动目录")
            .changed();
        if ui.button("选择文件夹").small().outline().clicked() {
            ui.show_file_dialog(key, FileDialog::open_folder().title("选择工作目录"));
        }
    });
    changed
}

type SessionKey = (usize, Option<usize>, bool);

/// 停止输入多久后把未发送草稿写入数据库；每帧只比较，不每帧写。
const DRAFT_BACKUP_DELAY: Duration = Duration::from_millis(1500);

/// 草稿落库防抖状态：`seen`/`caret` 是上一帧的草稿与光标，`due` 是这次改动该写入的时刻，
/// `failed` 记录最近一次整库写入失败、需要关窗时重试。
#[derive(Default)]
struct DraftBackup {
    owner: Option<usize>,
    seen: String,
    caret: usize,
    due: Option<Duration>,
    failed: bool,
}

/// 选区改写的四个动作：只把提示词插进草稿，不自动发送。
const SNIPPET_ACTIONS: [(&str, &str); 4] = [
    ("润色", "润色下面这段文字，让表达更通顺准确，保持原意："),
    ("改写", "改写下面这段文字，调整结构与措辞，保持要点不变："),
    ("翻译", "翻译下面这段文字，中文译为英文，其它语言译为中文："),
    ("总结", "总结下面这段文字的要点，用简洁的列表输出："),
];

/// 输入区跨帧复用的就地 Markdown 编辑器。
#[derive(Default)]
pub(super) struct Composer {
    editor: Editor,
    /// 编辑器当前身份；切换会话后先恢复落库的光标位置。
    owner: Option<SessionKey>,
    backup: DraftBackup,
}

impl Composer {
    // 整库保存后把防抖快照对齐当前会话，避免同一草稿再写一次。
    pub(super) fn mark_saved(&mut self, owner: Option<usize>, draft: &str, caret: usize) {
        self.backup.owner = owner;
        self.backup.seen.clear();
        self.backup.seen.push_str(draft);
        self.backup.caret = caret;
        self.backup.due = None;
        self.backup.failed = false;
    }

    #[cfg(test)]
    pub(super) fn editor_scroll_row(&self) -> usize {
        self.editor.scroll_row()
    }

    #[cfg(test)]
    pub(super) fn editor_focused(&self) -> bool {
        self.editor.focused()
    }

    #[cfg(test)]
    pub(super) fn editor_selection(&self) -> crate::ai::editor::Selection {
        self.editor.selection()
    }

    #[cfg(test)]
    pub(super) fn editor_find_open(&self) -> bool {
        self.editor.find_open()
    }

    #[cfg(test)]
    pub(super) fn editor_expanded(&self) -> bool {
        self.editor.expanded()
    }

    pub(super) fn paint(&self, frame: &mut cpui::Frame<'_>, rect: cpui::Rect) {
        self.editor.paint(frame, rect);
    }
}

#[derive(Default)]
pub(super) struct ModelPicker {
    draft: Session,
    target: Option<SessionKey>,
    loaded: bool,
    models: Vec<String>,
    pending: Option<Receiver<Result<Vec<String>, String>>>,
    error: String,
    query: String,
    pub(super) presence: agent_icon::AgentPresence,
}

impl ModelPicker {
    fn refresh(&mut self) {
        self.error.clear();
        self.loaded = true;
        self.pending = Some(runtime::list_models("pi"));
    }

    fn apply_models(&mut self, models: Vec<String>) {
        self.models = models
            .into_iter()
            .filter(|id| is_conversational_model(id))
            .collect();
    }

    #[cfg(test)]
    pub(super) fn set_models(&mut self, models: Vec<String>) {
        self.apply_models(models);
        self.loaded = true;
        self.pending = None;
        self.error.clear();
    }

    pub(super) fn ensure_agents(&mut self) {
        self.presence.ensure(runtime::local_agent_path);
    }

    pub(super) fn refresh_agents(&mut self) {
        self.presence.refresh(runtime::local_agent_path);
    }

    // 列表只提供候选，不改写输入。切换 Agent 或会话时，迟到的结果不能覆盖用户选择。
    fn candidates(&mut self, ui: &mut Ui<'_>) {
        if !self.loaded { self.refresh(); }
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(Ok(models)) => self.apply_models(models),
                Ok(Err(e)) => self.error = e,
                Err(TryRecvError::Disconnected) => self.error = "模型列表读取中断".into(),
                Err(TryRecvError::Empty) => {
                    ui.request_repaint_after(Duration::from_millis(80));
                    ui.text("正在读取本机模型…").text_sm().muted();
                    return;
                }
            }
            self.pending = None;
        }
        ui.row().w_fill().items_center().gap(6).children(|ui| {
            ui.text_input(&mut self.query).small().w_fill().clearable().placeholder("搜索模型或服务商");
            if ui.button("刷新模型").icon(Icon::Refresh).icon_only().ghost().small().tooltip("刷新模型").clicked() {
                self.refresh();
            }
        });
        if !self.error.is_empty() { ui.text(&self.error).text_sm().muted().w_fill(); }
        let q = self.query.trim().to_lowercase();
        ui.scroll().w_fill().h(128).gap(2).children(|ui| {
            let mut any = false;
            for id in self.models.iter().filter(|s| q.is_empty() || s.to_lowercase().contains(&q)) {
                any = true;
                let button = ui.button(id).small().w_fill().tooltip(id);
                let button = if *id == self.draft.model { button.icon(Icon::Check).outline() } else { button.ghost() };
                if button.clicked() { self.draft.model.clone_from(id); }
            }
            if !any { ui.text("没有匹配项，可手动填写模型").text_sm().muted(); }
        });
    }

    fn show(
        &mut self,
        ui: &mut Ui<'_>,
        session: &mut Session,
        settings: &Settings,
        native: Option<&NativeSession>,
        target: SessionKey,
        running: bool,
    ) -> bool {
        self.ensure_agents();
        // 已导入会话只认原 Agent；普通会话沿用当前会话保存的选择。
        let provider = native.map_or(session.provider.as_str(), |native| native.provider.as_str());
        let model = if session.model.is_empty() { "默认模型" } else { &session.model };
        let effort = if session.effort.is_empty() { String::new() } else { format!(" · {}", session.effort) };
        let name = PROVIDERS.iter().find(|(id, _)| *id == provider).map_or("Agent", |p| p.1);
        let status = self.presence.summary(provider);
        let next_note = if running { " · 下一轮生效" } else { "" };
        let label = format!("{name} · {model}{effort}{next_note}\n{status}");
        let short = if ui.available_width() < 520. { model.rsplit('/').next().unwrap_or(model) } else { model };
        let short = compact(short, if ui.available_width() < 520. { 14 } else { 30 });
        let mut trigger_button = ui.button(format!("{name}  {short}{effort}{next_note}"))
            .ghost().icon_end(Icon::ChevronDown).aria_label("选择模型").tooltip(&label);
        if let Some(icon) = agent_icon::source(provider) {
            trigger_button = trigger_button.icon(icon);
        }
        let trigger = trigger_button.response();
        if trigger.clicked() {
            self.draft = session.clone();
            if let Some(native) = native {
                self.draft.provider = native.provider.clone();
                self.draft.cwd = native.cwd.clone();
            }
            self.target = Some(target);
            self.query.clear();
        }
        let width = (ui.window_size().0 - 36.).min(408.);
        ui.popover(&trigger).side(Side::Top).align(Align::End).w(width).children(|ui| {
            // 切换会话后旧弹层即使残留也不能把草稿应用给新会话。
            if self.target != Some(target) {
                ui.close_popover();
                return false;
            }
            if let Some(native) = native {
                let name = PROVIDERS.iter().find(|(id, _)| *id == native.provider).map_or("Agent", |p| p.1);
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    agent_icon::show(ui, &native.provider, 18.);
                    ui.text(name).text_sm().font_semibold();
                    ui.text("导入会话沿用原 Agent，不可切换").text_sm().muted().w_fill();
                });
            } else {
                let mut agent = self.draft.provider.as_str();
                if ui.segmented(&mut agent).w_fill().small().aria_label("会话 Agent").children(|g| {
                    for (key, label) in PROVIDERS {
                        let item = g.item(key, label);
                        let _ = match agent_icon::source(key) {
                            Some(icon) => item.icon(icon),
                            None => item,
                        };
                    }
                }) {
                    self.draft.model = settings.default_model(agent);
                    self.draft.effort.clear();
                    self.draft.provider = agent.into();
                    self.query.clear();
                }
            }
            agent_icon::availability(ui, &self.draft.provider, &self.presence);
            if ui.button("重新检测本机 Agent").icon(Icon::Refresh).small().ghost().clicked() {
                self.refresh_agents();
                ui.request_repaint();
            }
            let pi = self.draft.provider == "pi";
            if pi { self.candidates(ui); }
            let model_icon = agent_icon::source(&self.draft.provider).unwrap_or_else(|| Icon::Sparkle.into());
            ui.text_input(&mut self.draft.model).w_fill().icon(model_icon).clearable().aria_label("模型标识")
                .placeholder(if pi { "provider/model，留空使用默认模型" } else { "模型名称，留空使用默认模型" });
            ui.separator();
            ui.text("思考强度").text_sm().font_semibold();
            ui.row().w_fill().flex_wrap().gap(4).children(|ui| {
                for (id, title) in [("", "默认"), ("off", "关"), ("minimal", "最小"), ("low", "低"),
                    ("medium", "中"), ("high", "高"), ("xhigh", "超高"), ("max", "最大")] {
                    if (id == "off" && !pi) || (id == "minimal" && self.draft.provider == "claude") { continue; }
                    let b = ui.button(title).small();
                    let b = if self.draft.effort == id { b.primary() } else { b.ghost() };
                    if b.clicked() { self.draft.effort = id.into(); }
                }
            });
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                ui.text(if running { "仅当前对话 · 运行中修改下一轮生效" } else { "仅当前对话 · 按模型能力生效" }).text_sm().muted().w_fill();
                if ui.button("应用模型").icon(Icon::Check).primary().small().clicked() {
                    self.draft.model = self.draft.model.trim().to_string();
                    if let Some(native) = native {
                        self.draft.provider = native.provider.clone();
                        self.draft.cwd = native.cwd.clone();
                    }
                    session.clone_from(&self.draft);
                    self.target = None;
                    ui.close_popover();
                    return true;
                }
                false
            })
        }).unwrap_or(false)
    }
}

fn is_conversational_model(id: &str) -> bool {
    // 非对话模型不出现在候选列表，手动输入模型标识仍可使用。
    const NON_CHAT: [&str; 13] = [
        "embedding", "embed-", "rerank", "moderation", "image", "imagen", "seedance",
        "sora", "veo", "whisper", "tts", "transcription", "speech",
    ];
    let lower = id.to_lowercase();
    !NON_CHAT.iter().any(|key| lower.contains(key))
}

fn compact(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let mut label: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() { label.push('…'); }
    label
}

fn input_surface(t: Theme) -> Color {
    t.surface.mix(t.foreground, if t.is_dark() { 0.055 } else { 0.015 })
}

/// 选区非空时在编辑区上方给一行上下文条；点动作只把提示词交给草稿，不改选区外的文字。
fn selection_bar(ui: &mut Ui<'_>, draft: &str, selection: Selection) -> Option<String> {
    let t = ui.theme();
    let (start, end) = (selection.anchor.min(selection.caret), selection.anchor.max(selection.caret));
    let selected = draft.get(start..end).filter(|text| !text.trim().is_empty())?;
    let count = selected.chars().count();
    // 预览压成单行取前 24 字，窄栏减到 8 字，全文交给悬停提示。
    let head_chars = if ui.available_width() < 520. { 8 } else { 24 };
    let flat = selected.split_whitespace().collect::<Vec<_>>().join(" ");
    let head: String = flat.chars().take(head_chars).collect();
    let preview = if head.len() < flat.len() { format!("{head}…") } else { head };
    let mut prompt = None;
    ui.row().w_fill().items_center().gap(4).children(|ui| {
        ui.row().items_center().gap(6).h(24).px(9).rounded(8)
            .bg(t.accent.alpha(0.085)).border(1, t.accent.alpha(0.22))
            .children(|ui| {
                ui.icon(Icon::Highlight).size(12).text_color(t.accent);
                ui.text(format!("已选中 · “{preview}” · {count} 字")).text_sm().truncate().tooltip(selected);
            });
        ui.spacer();
        for (label, instruction) in SNIPPET_ACTIONS {
            if ui.button(label).small().outline()
                .tooltip(format!("把「{label}」提示词插入草稿光标处，不发送")).clicked()
            {
                prompt = Some(snippet_prompt(instruction, selected));
            }
        }
    });
    prompt
}

/// 提示词后把选区原文按引用行附上，插入的是草稿文本而不是发送请求。
fn snippet_prompt(instruction: &str, selected: &str) -> String {
    let mut prompt = format!("{instruction}\n\n");
    for line in selected.lines() {
        prompt.push_str("> ");
        prompt.push_str(line);
        prompt.push('\n');
    }
    prompt.push('\n');
    prompt
}

fn find_bar(ui: &mut Ui<'_>, editor: &mut Editor, draft: &mut String) -> Option<cpui::Response> {
    if !editor.find_open() {
        return None;
    }
    let t = ui.theme();
    let (_, _, no_results) = editor.find_summary(draft);
    let border = if no_results { t.danger.alpha(if t.is_dark() { 0.7 } else { 0.55 }) } else { t.border };
    let fill = if no_results { t.danger.alpha(if t.is_dark() { 0.18 } else { 0.10 }) } else { t.surface };
    let mut find_response = None;
    ui.column().w_fill().gap(4).children(|ui| {
        ui.row().w_fill().items_center().gap(4).children(|ui| {
            let input = ui
                .row()
                .w_fill()
                .items_center()
                .h(30)
                .px(8)
                .rounded(9)
                .bg(fill)
                .border(1, border)
                .focus_within(|s| s.ring(3, t.ring))
                .children(|ui| {
                    ui.text_input(editor.find_query_mut())
                        .w_fill()
                        .unframed()
                        .small()
                        .icon(Icon::Search)
                        .aria_label("查找")
                        .placeholder("查找草稿")
                        .response()
                });
            if input.changed() {
                editor.find_query_edited(draft);
                ui.request_repaint();
            }
            if input.submitted() {
                let shift = ui.input().shift
                    || ui.input().shortcuts.contains(&Shortcut::new(Key::Enter).shift());
                editor.find_step(draft, !shift);
                ui.request_repaint();
            }
            find_response = Some(input);
            let (current, total, no_results) = editor.find_summary(draft);
            let count = if no_results { "无结果".to_owned() } else { format!("{current}/{total}") };
            ui.text(count).text_sm().muted();
            if ui.button("上一个匹配").icon(Icon::ChevronUp).icon_only().small().ghost()
                .tooltip("上一个匹配").disabled(total == 0).clicked()
            {
                editor.find_step(draft, false);
                ui.request_repaint();
            }
            if ui.button("下一个匹配").icon(Icon::ChevronDown).icon_only().small().ghost()
                .tooltip("下一个匹配").disabled(total == 0).clicked()
            {
                editor.find_step(draft, true);
                ui.request_repaint();
            }
            let replace = editor.find_replace_open();
            let replace_tip = if replace { "收起替换" } else { "展开替换" };
            if ui.button(replace_tip).icon(Icon::Replace).icon_only().small().ghost()
                .tooltip(replace_tip).clicked()
            {
                editor.toggle_replace();
                ui.request_repaint();
            }
            if ui.button("关闭查找").icon(Icon::Close).icon_only().small().ghost()
                .tooltip("关闭查找 · Esc").clicked()
            {
                editor.close_find();
                ui.request_repaint();
            }
        });
        if editor.find_replace_open() {
            ui.row().w_fill().items_center().gap(4).children(|ui| {
                let (_, total, _) = editor.find_summary(draft);
                let disabled = editor.find_query().is_empty() || total == 0;
                ui.row()
                    .w_fill()
                    .items_center()
                    .h(30)
                    .px(8)
                    .rounded(9)
                    .bg(t.surface)
                    .border(1, t.border)
                    .focus_within(|s| s.ring(3, t.ring))
                    .children(|ui| {
                        ui.text_input(editor.replace_query_mut())
                            .w_fill()
                            .unframed()
                            .small()
                            .aria_label("替换为")
                            .placeholder("替换为");
                    });
                if ui.button("替换").small().disabled(disabled).clicked() {
                    editor.replace_current(draft);
                    ui.request_repaint();
                }
                if ui.button("全部替换").small().disabled(disabled).clicked() {
                    editor.replace_all(draft);
                    ui.request_repaint();
                }
            });
        }
    });
    if let Some(response) = find_response && editor.take_find_focus() {
        ui.focus(&response);
    }
    find_response
}

// 流光只画在输入区外圈，编辑器及其焦点始终使用同一棵控件树；等授权、停止中与减少动效时保持静态。
fn input_frame(ui: &mut Ui<'_>, flowing: bool, body: impl FnOnce(&mut Ui<'_>)) {
    let t = ui.theme();
    let now = ui.elapsed();
    let typing = now < ui.local("typing-until", || Duration::ZERO);
    let frame = ui.column().w_fill().rounded(17).p(1);
    let frame = if t.motion > 0. && (flowing || typing) {
        let phase = now.as_secs_f32() * 1.6;
        let colors = [0x627dff, 0xb16af4, 0xf36199, 0xffac53, 0x48c58d, 0x31c6e7];
        let hue = |offset: usize| {
            let i = (phase as usize + offset) % colors.len();
            Color::hex(colors[i]).mix(Color::hex(colors[(i + 1) % colors.len()]), phase.fract())
        };
        frame.bg_gradient(Gradient::linear(105. + 20. * phase.sin(), hue(0), hue(4)).via(hue(2)))
    } else {
        frame.bg(t.border).focus_within(|s| s.bg(t.accent))
    };
    frame.children(|ui| {
        ui.column()
            .w_fill()
            .px(12).pt(13).pb(10).gap(8)
            .bg(input_surface(t))
            .rounded(16)
            .children(body);
    });
    // 生成态动画由会话 tick 驱动重绘，这里只补输入后的短暂高亮，不另加运行时轮询。
    if typing && !flowing && t.motion > 0. {
        ui.request_repaint_after(Duration::from_millis(50));
    }
}

fn progress(ui: &mut Ui<'_>, flight: &super::Flight) {
    let elapsed = flight.started.elapsed();
    let seconds = elapsed.as_secs();
    let t = ui.theme();
    let moving = t.motion > 0. && !flight.stopping && flight.approval.is_none();
    let color = if flight.approval.is_some() { t.warning } else { t.accent };
    ui.canvas(15, 15).pointer_events_none().paint(|p| {
        for (index, cell) in [0, 1, 2, 5, 8, 7, 6, 3, 4].into_iter().enumerate() {
            let age = (elapsed.as_secs_f32() * 8. - index as f32).rem_euclid(8.);
            let alpha = if !moving || cell == 4 { 0.52 } else { 0.22 + 0.78 * (1. - age / 8.).powi(3) };
            let center = (2.5 + (cell % 3) as f32 * 5., 2.5 + (cell / 3) as f32 * 5.);
            p.circle(center, 0.85, 1.7, color.alpha(alpha));
        }
    });
    let time = if seconds >= 60 { format!("{} 分 {:02} 秒", seconds / 60, seconds % 60) } else { format!("{seconds} 秒") };
    ui.text(time).text_sm().font_semibold().tooltip(flight.status());
}

impl super::Metrics {
    // 底栏只概览末轮，历史轮次的原始计数仍跟着回答显示。
    fn status(&self, ui: &mut Ui<'_>) {
        let ink = ui.theme().muted_foreground;
        ui.icon(Icon::Plug).size(14).text_color(ink);
        ui.text(format!("MCP {}", self.mcp)).text_sm().muted().tooltip("末轮批准启用的服务数，不代表连接成功");
        if let (Some(read), Some(input)) = (self.cache_read, self.input.filter(|&n| n > 0)) {
            ui.icon(Icon::Database).size(14).text_color(ink);
            ui.text(format!("{:.0}%", 100. * read as f64 / input as f64)).text_sm().muted()
                .tooltip(format!("末轮缓存读取 {read} / 输入 {input}"));
        }
        if let (Some(used), Some(limit)) = (self.context_used, self.context_limit.filter(|&n| n > 0)) {
            let fraction = used as f64 / limit as f64;
            let accent = ui.theme().accent;
            let ring = ui.canvas(14, 14).aria_role(cpui::accesskit::Role::Button).aria_label("上下文占用").paint(|p| {
                use std::f32::consts::{FRAC_PI_2, TAU};
                let alpha = if p.response().hovered() { 0.5 } else { 0.28 };
                p.circle((7., 7.), 5., 2., ink.alpha(alpha));
                let mut arc = cpui::Path::new();
                arc.arc((7., 7.), 5., -FRAC_PI_2, TAU * fraction.min(1.) as f32 - FRAC_PI_2);
                p.stroke_path(&arc, cpui::StrokeStyle::new(2.), accent);
            });
            ui.text(format!("{:.0}%", 100. * fraction)).text_sm().muted()
                .tooltip(format!("末次调用上下文 {used} / {limit}，点击看明细"));
            ui.popover(&ring).side(Side::Top).align(Align::End).w(320.).children(|ui| {
                self.context_details(ui, used, limit);
            });
        }
    }

    // 只读末轮 Metrics：上下文占用与最近一轮 Token 拆分、缓存命中率。
    fn context_details(&self, ui: &mut Ui<'_>, used: u64, limit: u64) {
        let accent = ui.theme().accent;
        let fraction = (used as f64 / limit as f64).clamp(0., 1.);
        ui.column().w_fill().gap(6).children(|ui| {
            ui.text("上下文占用").text_sm().font_semibold();
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text(format!("{used} / {limit}")).text_sm().w_fill();
                ui.text(format!("{:.0}%", 100. * fraction)).text_sm().muted();
            });
            usage_meter(ui, fraction, accent);
            ui.separator();
            ui.text("最近一轮").text_sm().font_semibold();
            for (label, value) in [
                ("输入", self.input),
                ("输出", self.output),
                ("缓存读", self.cache_read),
                ("缓存写", self.cache_write),
            ] {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(label).text_sm().muted();
                    ui.spacer();
                    ui.text(value.map_or_else(|| "—".to_owned(), |n| n.to_string())).text_sm();
                });
            }
            let rate = self.cache_read.filter(|_| self.input.is_some_and(|n| n > 0))
                .map(|read| read as f64 / self.input.unwrap_or(0) as f64);
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.text("缓存命中率").text_sm().muted();
                ui.spacer();
                ui.text(rate.map_or_else(|| "—".to_owned(), |r| format!("{:.1}%", 100. * r.clamp(0., 1.)))).text_sm();
            });
            if let Some(rate) = rate {
                usage_meter(ui, rate.clamp(0., 1.), ui.theme().success);
            }
            ui.text("仅统计当前会话上下文").text_sm().muted();
        });
    }
}

fn usage_meter(ui: &mut Ui<'_>, fraction: f64, color: Color) {
    let track = ui.theme().muted.alpha(0.28);
    ui.canvas(cpui::Sizing::FILL, 6.).pointer_events_none().paint(|p| {
        let (w, h) = p.size();
        p.rounded(cpui::Rect::new(0., 0., w, h), 3., track);
        let filled = (w as f64 * fraction.clamp(0., 1.)) as f32;
        if filled > 0.5 {
            p.rounded(cpui::Rect::new(0., 0., filled, h), 3., color);
        }
    });
}

fn approval_preview(ui: &mut Ui<'_>, request: &str) {
    let t = ui.theme();
    // 只给桥接层标出的预览着色，保留原始授权范围和截断警告。
    let Some((title, lines)) = request.split_once("\n预览（未执行）\n") else {
        ui.text(request).w_fill().text_sm();
        return;
    };
    ui.text(title).w_fill().text_sm();
    ui.text("预览（未执行）").text_sm().muted();
    for line in lines.lines() {
        let ink = if line.starts_with("- ") { t.danger } else if line.starts_with("+ ") { t.success } else { t.warning };
        ui.row().w_fill().px(6).py(2).bg(t.surface.mix(ink, 0.14)).children(|ui| {
            ui.text(line).mono().w_fill().text_sm();
        });
    }
}

impl Assistant {
    fn add_images(&mut self, sources: Vec<Source>) {
        self.notice = self.chat_mut().pictures.queue(sources).err().unwrap_or_default();
        self.focus_input = true;
    }

    // 未发送草稿停手 1.5 秒后随会话写库一次；每帧只借用比较，不复制文本。
    fn backup_draft(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let now = ui.elapsed();
        let owner = self.active.filter(|i| *i < self.history.len());
        if self.composer.backup.owner != owner {
            // 切到新对话、复核草稿或另一会话前，上一段已有会话的待写草稿要随整份 history 落盘。
            let state = &self.composer.backup;
            let pending = state.owner.is_some() && (state.due.is_some() || state.failed);
            if pending && self.save(db) {
                return;
            }
            // 写入失败也要对齐到新会话，同时保留整库尚未成功刷写的事实供关窗重试。
            let failed = pending || self.composer.backup.failed;
            let Self { history, composer, .. } = self;
            match owner {
                Some(i) => composer.mark_saved(Some(i), &history[i].draft, history[i].draft_caret),
                None => composer.mark_saved(None, "", 0),
            }
            composer.backup.failed = failed;
            return;
        }
        let Some(owner) = owner else { return };
        let changed = {
            let chat = &self.history[owner];
            let state = &self.composer.backup;
            state.seen.as_str() != chat.draft.as_str() || state.caret != chat.draft_caret
        };
        if changed {
            let chat = &self.history[owner];
            let state = &mut self.composer.backup;
            state.seen.clear();
            state.seen.push_str(&chat.draft);
            state.caret = chat.draft_caret;
            state.due = Some(now + DRAFT_BACKUP_DELAY);
        }
        let Some(due) = self.composer.backup.due else { return };
        if now < due {
            ui.request_repaint_after(due - now);
            return;
        }
        // 草稿已在内存会话里，这里只把会话落库；写失败只提示，失败标识留给关窗重试。
        self.flush_draft_backup(db, false);
    }

    // 把到期或待补写的草稿落库；`retry_failed` 为真时（关窗）重试上次失败的写入。
    pub(crate) fn flush_draft_backup(&mut self, db: &Connection, retry_failed: bool) -> bool {
        let state = &self.composer.backup;
        let pending = state.due.is_some() || (retry_failed && state.failed);
        if !pending {
            return true;
        }
        self.composer.backup.due = None;
        if self.save(db) {
            return true;
        }
        self.composer.backup.failed = true;
        false
    }

    pub(super) fn queued_messages(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let Some(owner) = self.active else { return };
        let now = ui.elapsed();
        // 撤销窗口只对当前会话展示，过期或切走后清理。
        let undo = self.queue_undo.as_ref().filter(|undo| undo.owner == owner && now < undo.deadline);
        let mut undo_click = false;
        if let Some(undo) = undo {
            let deadline = undo.deadline;
            ui.row().w_fill().items_center().gap(6).px(14).children(|ui| {
                ui.text("已移出排队消息").text_sm().muted().w_fill();
                if ui.button("撤销").icon(Icon::Undo).small().ghost().aria_label("撤销移出排队消息").clicked() {
                    undo_click = true;
                }
            });
            let remaining = deadline.saturating_sub(now);
            if !remaining.is_zero() {
                ui.request_repaint_after(remaining);
            }
        } else if self.queue_undo.is_some() {
            self.queue_undo = None;
        }
        let mut queue_changed = false;
        if undo_click && let Some(undo) = self.queue_undo.take() {
            let chat = &mut self.history[undo.owner];
            let index = undo.index.min(chat.queue.len());
            chat.queue.insert(index, undo.message);
            chat.queue_paused = undo.paused;
            chat.queue_restored = false;
            queue_changed = true;
        }
        let chat = &self.history[owner];
        let count = chat.queue.len();
        if count == 0 {
            return;
        }
        let t = ui.theme();
        let (expanded, last_hover) = ui.local("queue-open", || (false, None::<Duration>));
        let open = count > 1 && expanded;
        let depth = if open { 0 } else { (count - 1).min(2) as i32 };
        let can_edit = chat.draft.is_empty() && chat.pictures.empty();
        let (mut edit, mut discard, mut up, mut down, mut front, mut resume, mut toggle) =
            (None, None, None, None, None, false, false);
        let visible = if open { count } else { 1 };
        let actions = open || count == 1;
        // 限制展开区的高度，不截断队列。队首始终从输入框上沿开始显示。
        let cards = if open {
            let height = (ui.window_size().1 * 0.35).clamp(78., 318.);
            ui.scroll().stick_to_end().max_h(height).gap(4).pt(2)
        } else {
            ui.stack().h(38 + depth * 11)
        };
        let (_, area) = cards.w_fill().px(14).children_with_response(|ui| {
            for layer in (1..=depth).rev() {
                let inset = 14 + layer * 9;
                ui.row().absolute().left(inset).right(inset).bottom(layer * 11)
                    .h(36).rounded(14).bg(t.muted.mix(t.surface, 0.18)).bordered().shadow_sm().children(|_| {});
            }
            // 从后往前绘制，最先发送的消息在最上层并贴近输入框。
            for index in (0..visible).rev() {
                let message = &chat.queue[index];
                let n = index + 1;
                let card = if open { ui.row().w_fill() } else { ui.row().absolute().left(14).right(14).bottom(0) };
                let card = card.h(36).px(10).gap(8).items_center().rounded(14)
                    .bg(t.surface.mix(t.muted, 0.55))
                    .bordered().shadow_sm();
                card.children(|ui| {
                    if message.next {
                        ui.column().w(2).h(20).rounded(1).bg(t.accent);
                    }
                    ui.row().rounded_full().px(6).bg(t.surface).bordered().children(|ui| {
                        ui.text(n.to_string()).text_sm().muted();
                    });
                    ui.text(message.text.trim().lines().next().unwrap_or("图片"))
                        .w_fill().text_sm().truncate().tooltip(&message.text);
                    if !message.images.is_empty() { ui.text(format!("{} 个附件", message.images.len())).text_sm().muted(); }
                    if index == 0 && chat.queue_paused {
                        ui.text(if chat.queue_restored { "上次未发送" } else { "已暂停" }).text_sm().muted();
                        resume = ui.button(if chat.queue_restored { "确认发送" } else { "继续" }).small().ghost().disabled(self.busy()).clicked();
                    }
                    if index == 0 && count > 1 && ui.button(format!("{count} 条排队"))
                        .icon_end(if open { Icon::ChevronDown } else { Icon::ChevronUp }).small().ghost().clicked() {
                        toggle = true;
                    }
                    if actions && ui.button(format!("上移排队消息 {n}")).icon(Icon::ArrowUp).small().ghost().icon_only()
                        .disabled(index == 0).tooltip("上移").clicked() { up = Some(index); }
                    if actions && ui.button(format!("下移排队消息 {n}")).icon(Icon::ArrowDown).small().ghost().icon_only()
                        .disabled(index + 1 >= count).tooltip("下移").clicked() { down = Some(index); }
                    if actions && ui.button(format!("设为下一轮 {n}")).icon(Icon::FastForward).small().ghost().icon_only()
                        .disabled(index == 0 && message.next).tooltip("设为下一轮").clicked() { front = Some(index); }
                    if actions && ui.button(format!("编辑排队消息 {n}")).icon(Icon::Undo).small().ghost().icon_only()
                        .disabled(!can_edit).tooltip(if can_edit { "撤回到输入框重新编辑" } else { "请先处理当前草稿" }).clicked() { edit = Some(index); }
                    if actions && ui.button(format!("移出排队消息 {n}")).icon(Icon::Close).small().ghost().icon_only()
                        .tooltip("移出队列").clicked() { discard = Some(index); }
                });
            }
        });
        // 整组命中区含按钮和卡片间隙，移出后延迟收起，避免移到操作按钮时闪回叠卡。
        let inside = ui.input().pointer.is_some_and(|(x, y)| area.rect().contains(x, y));
        let mut next = (open, last_hover);
        if count == 1 {
            next = (false, None);
        } else if toggle {
            next = (!open, inside.then_some(now));
        } else if inside {
            next = (open || last_hover.is_none(), Some(now));
        } else if let Some(last) = last_hover {
            let wait = (last + Duration::from_millis(160)).saturating_sub(now);
            if wait.is_zero() { next = (false, None); } else { ui.request_repaint_after(wait); }
        }
        ui.local_mut("queue-open", || (false, None::<Duration>), |state| *state = next);
        if next.0 != open { ui.request_repaint(); }
        if let Some(i) = up {
            if i > 0 {
                let chat = &mut self.history[owner];
                chat.queue.swap(i, i - 1);
                for message in chat.queue.iter_mut() { message.next = false; }
                queue_changed = true;
            }
        } else if let Some(i) = down {
            let chat = &mut self.history[owner];
            if i + 1 < chat.queue.len() {
                chat.queue.swap(i, i + 1);
                for message in chat.queue.iter_mut() { message.next = false; }
                queue_changed = true;
            }
        } else if let Some(i) = front {
            let chat = &mut self.history[owner];
            if let Some(mut item) = chat.queue.remove(i) {
                for message in chat.queue.iter_mut() { message.next = false; }
                item.next = true;
                chat.queue.push_front(item);
                queue_changed = true;
            }
        } else if let Some(i) = edit.or(discard) {
            let paused = self.history[owner].queue_paused;
            let mut removed = None;
            {
                let chat = &mut self.history[owner];
                if let Some(item) = chat.queue.remove(i) {
                    if edit.is_some() {
                        chat.draft = item.text;
                        chat.pictures.items = item.images;
                        self.focus_input = true;
                    } else {
                        removed = Some(QueueUndo {
                            owner,
                            index: i,
                            message: item,
                            paused,
                            deadline: now + Duration::from_secs(8),
                        });
                    }
                }
                if chat.queue.is_empty() {
                    chat.queue_paused = false;
                    chat.queue_restored = false;
                }
                queue_changed = true;
            }
            if let Some(undo) = removed {
                self.queue_undo = Some(undo);
            }
        } else if resume {
            self.send_queued(db, owner);
        }
        if queue_changed {
            self.save(db);
        }
    }

    fn stash_control(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 工具条里清空/停止等按钮随草稿显隐，固定 key 才不会让暂存浮层在草稿变化时丢掉开关状态。
        let trigger = ui.key("stash", |ui| {
            ui.button("暂存草稿").icon(Icon::Archive).icon_only().small().ghost()
                .tooltip("暂存当前草稿 · Alt+Shift+S").response()
        });
        // 编辑区聚焦时会认领输入文字的快捷键，所以直接看原始快捷键队列。
        let shortcut = ui.input().shortcuts.contains(&Shortcut::new('s').alt().shift());
        let draft_nonempty = !self.chat().draft.is_empty();
        if draft_nonempty && (trigger.clicked() || shortcut) {
            self.stash_current(db);
        }
        let previews: Vec<String> = self.chat().stash.iter()
            .map(|item| compact(item.trim().lines().next().unwrap_or(""), 28))
            .collect();
        let mut picked = None;
        ui.popover(&trigger).side(Side::Top).align(Align::End).w(300.).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                ui.text("暂存草稿").text_sm().font_semibold();
                if previews.is_empty() {
                    ui.text("还没有暂存草稿").text_sm().muted();
                } else {
                    ui.scroll().w_fill().max_h(204.).gap(4).children(|ui| {
                        for (index, preview) in previews.iter().enumerate() {
                            let label = if preview.is_empty() { "（空行）" } else { preview.as_str() };
                            if ui.button(label).small().w_fill().ghost()
                                .aria_label(format!("取回暂存草稿 {}", index + 1)).clicked()
                            {
                                picked = Some(index);
                                ui.close_popover();
                            }
                        }
                    });
                }
                ui.text("点击取回或与当前草稿互换，不会自动发送").text_sm().muted();
            });
        });
        if let Some(index) = picked {
            self.stash_take(db, index);
        }
    }

    fn stash_current(&mut self, db: &Connection) {
        let chat = self.chat_mut();
        let text = chat.draft.clone();
        if text.is_empty() {
            return;
        }
        let previous_draft = std::mem::take(&mut chat.draft);
        let previous_stash = chat.stash.clone();
        chat.stash.push(text);
        if !self.save(db) {
            let chat = self.chat_mut();
            chat.draft = previous_draft;
            chat.stash = previous_stash;
            return;
        }
        self.focus_input = true;
        self.notice.clear();
    }

    fn stash_take(&mut self, db: &Connection, index: usize) {
        let chat = self.chat_mut();
        let Some(item) = chat.stash.get(index).cloned() else { return };
        let previous_draft = chat.draft.clone();
        let previous_stash = chat.stash.clone();
        let old_draft = std::mem::replace(&mut chat.draft, item);
        if old_draft.is_empty() {
            chat.stash.remove(index);
        } else {
            chat.stash[index] = old_draft;
        }
        if !self.save(db) {
            let chat = self.chat_mut();
            chat.draft = previous_draft;
            chat.stash = previous_stash;
            return;
        }
        self.focus_input = true;
    }

    pub(super) fn composer(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 控件标识独立，切换会话不会复用另一份输入的选区或撤销记录。
        let key = (self.workspace.generation, self.active, self.reviewing);
        let image_key = ("ai-images", key);
        let paths = ui.file_dialog_result(image_key).unwrap_or_else(|| ui.dropped_files());
        if !paths.is_empty() {
            self.add_images(paths.iter().cloned().map(Source::File).collect());
        }
        ui.key(("composer", key), |ui| {
            if let Some(flight) = &mut self.run && !flight.stopping && self.active == Some(flight.owner)
                && let Some(request) = &flight.approval
            {
                let mut decision = None;
                ui.column().w_fill().p(12).gap(6).bg_surface().rounded(14).bordered().children(|ui| {
                    ui.text("Agent 请求授权").font_semibold();
                    let height = (ui.window_size().1 * 0.21).clamp(92., 200.);
                    ui.scroll().w_fill().max_h(height).gap(1).children(|ui| approval_preview(ui, request));
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        let reject = ui.button("拒绝").outline().clicked();
                        let allow = ui.button("仅允许这一次").primary().clicked();
                        if reject || allow { decision = Some(allow && !reject); }
                    });
                });
                if let Some(allow) = decision {
                    match flight.run.approve(allow) {
                        Ok(()) => {
                            flight.approval = None;
                            flight.phase = if allow { "已批准，等待执行" } else { "已拒绝，等待模型响应" }.into();
                        }
                        Err(e) => self.notice = e,
                    }
                }
            }
            let running = self.running_here();
            let flowing = running && self.run.as_ref().is_some_and(|r| !r.stopping && r.approval.is_none());
            let mut edited = false;
            let t = ui.theme();
            let base = if t.is_dark() { t.surface.mix(t.background, 0.4) } else { t.surface.mix(t.muted, 0.7) };
            let mut session = self.session();
            let native = self.chat().native_session();
            let mut changed = false;
            let hint = if running { "Enter 排队 · Shift+Enter 换行" } else { "Enter 发送 · Shift+Enter 换行" };
            let mut send = false;
            ui.column().w_fill().gap(0).rounded(17).bg(base).bordered().children(|ui| {
                input_frame(ui, flowing, |ui| {
                    // 切会话后编辑器会把光标重置到末尾，先记下落库位置，sync 之后再恢复。
                    let owner_changed = self.composer.owner != Some(key);
                    let restore_caret = owner_changed.then(|| self.chat().draft_caret).filter(|at| *at > 0);
                    // 上下文条读上一帧的选区；查找条打开时那个选区是命中，不算用户选区。
                    let snippet = if owner_changed || self.composer.editor.find_open() {
                        None
                    } else {
                        let selection = self.composer.editor.selection();
                        selection_bar(ui, &self.chat().draft, selection)
                    };
                    let mut notice = std::mem::take(&mut self.notice);
                    let (chat, thumbs) = self.current_and_thumbs();
                    chat.pictures.tray(ui, thumbs, db, &mut notice);
                    self.notice = notice;
                    // 自定义编辑区会自己处理 Enter 换行。用上帧的控件标识同时确认当前焦点，避免截获搜索框和输入法选词。
                    let previous: Option<cpui::Response> = ui.local("chat-editor", || None);
                    let previous_find: Option<cpui::Response> = ui.local("find-input", || None);
                    let editor_focused = previous.is_some_and(|editor| editor.focused());
                    let find_focused = previous_find.is_some_and(|input| input.focused());
                    // 设置项按平台 command 语义（⌘F / ⌘⌥F）；macOS 编辑器内另保留原 Ctrl 双路兼容，不由设置项派生。
                    let cmd_f = ui.shortcut_pressed(crate::desktop::configured_shortcut("chat.find"));
                    let ctrl_f = editor_focused && ui.shortcut_pressed(Shortcut::new('f').ctrl());
                    let replace_shortcut =
                        ui.shortcut_pressed(crate::desktop::configured_shortcut("chat.find_replace"))
                            || ui.shortcut_pressed(Shortcut::new('f').ctrl().alt());
                    // ⌘F 按焦点选目标：草稿编辑区 → 文件预览 → 当前会话；Alt 变体只给草稿查找。
                    if replace_shortcut || ctrl_f {
                        self.composer.editor.open_find(replace_shortcut);
                        ui.request_repaint();
                    } else if cmd_f {
                        if editor_focused {
                            self.composer.editor.open_find(false);
                        } else if self.files.is_open() && self.files.has_preview() {
                            self.workspace.close_find();
                            self.files.open_find();
                        } else if self.active.is_some() {
                            self.files.close_find();
                            self.workspace.open_find();
                        }
                        ui.request_repaint();
                    }
                    let find_escaped = if ui.key_pressed(Key::Escape)
                        && self.composer.editor.find_open()
                        && ui.input().preedit.is_empty()
                        && ui.take_key(Key::Escape)
                    {
                        self.composer.editor.close_find();
                        ui.request_repaint();
                        true
                    } else {
                        false
                    };
                    let input = ui.input();
                    // 悬停提示也会占用 Esc，编辑器仍持有焦点时允许一次按键停止当前轮。
                    let escape = ui.key_pressed(Key::Escape)
                        || previous.is_some_and(|editor| ui.key_pressed_on(&editor, Key::Escape));
                    let submit = input.preedit.is_empty() && !input.shift
                        && !input.shortcuts.contains(&Shortcut::new(Key::Enter).shift())
                        && previous.is_some_and(|editor| ui.key_pressed_on(&editor, Key::Enter))
                        && ui.take_key(Key::Enter);
                    let stop = running && escape && !find_escaped && !find_focused
                        && ui.input().preedit.is_empty() && ui.take_key(Key::Escape);
                    let (draft, turns) = match self.active {
                        Some(i) => {
                            let chat = &mut self.history[i];
                            (&mut chat.draft, &chat.turns)
                        }
                        None if self.reviewing => (&mut self.review_chat.draft, &self.review_chat.turns),
                        None => (&mut self.new_chat.draft, &self.new_chat.turns),
                    };
                    self.composer.editor.sync(draft, key);
                    if owner_changed {
                        self.composer.owner = Some(key);
                        if let Some(at) = restore_caret {
                            self.composer.editor.set_caret(at);
                        }
                    }
                    // 提示词插到光标处并进入撤销记录，选区原文只作引用复制。
                    if let Some(text) = snippet {
                        self.composer.editor.insert_snippet(draft, &text);
                        self.focus_input = true;
                    }
                    let undo_key = self.composer.editor.find_open() && ui.take_key(Key::Undo);
                    let redo_key = self.composer.editor.find_open() && ui.take_key(Key::Redo);
                    let history_changed = if undo_key {
                        self.composer.editor.find_undo(draft)
                    } else if redo_key {
                        self.composer.editor.find_redo(draft)
                    } else {
                        false
                    };
                    let find_response = find_bar(ui, &mut self.composer.editor, draft);
                    ui.local_mut("find-input", || None::<cpui::Response>, |last| *last = find_response);
                    let editor = self.composer.editor.show(
                        ui,
                        draft,
                        "输入问题，或从工具台带入复核草稿",
                        key,
                        || {
                            turns
                                .iter()
                                .rev()
                                .take(50)
                                .rev()
                                .map(|turn| turn.question.clone())
                                .filter(|question| !question.trim().is_empty())
                                .collect()
                        },
                    );
                    ui.local_mut("chat-editor", || None, |last| *last = Some(editor.response));
                    // 每帧回写光标位置，切回会话或重启后恢复到同一处。
                    let caret = self.composer.editor.selection().caret;
                    self.chat_mut().draft_caret = caret;
                    edited = (editor.changed || history_changed) && ui.theme().motion > 0. && !running;
                    if editor.pasted && let Some(image) = ui.clipboard_image() {
                        self.add_images(vec![Source::Paste(image.into_png())]);
                    }
                    if std::mem::take(&mut self.focus_input) || self.composer.editor.take_editor_focus() {
                        ui.focus(&editor.response);
                    }
                    ui.row().w_fill().items_center().gap(2).children(|ui| {
                        if ui.button("添加图片").icon(Icon::Plus).icon_only().ghost()
                            .tooltip("添加图片，也可以粘贴或拖入").clicked() {
                            ui.show_file_dialog(image_key, FileDialog::open_files().title("添加图片").filter("图片", &["png", "jpg", "jpeg", "webp"]));
                        }
                        if (!self.draft_mut().is_empty() || !self.chat_mut().pictures.empty())
                            && ui.button("清空输入").icon(Icon::Close).icon_only().ghost().tooltip("清空输入").clicked()
                        {
                            self.notice.clear();
                            // 清空后立刻丢掉落库备份，不依赖防抖计时。
                            self.drop_draft_backup(db);
                            self.focus_input = true;
                        }
                        let expanded = self.composer.editor.expanded();
                        let expand_tip = if expanded { "收起编辑" } else { "展开编辑" };
                        if ui.button(expand_tip).icon(Icon::Expand).icon_only().ghost().tooltip(expand_tip).clicked() {
                            self.composer.editor.toggle_expanded();
                            ui.request_repaint();
                        }
                        ui.spacer();
                        self.stash_control(ui, db);
                        changed |= self.picker.show(ui, &mut session, &self.settings, native.as_ref(), key, running);
                        if let Some(flight) = &mut self.run
                            && (ui.with_theme(t.with_radius(20), |ui| ui.button("停止生成").icon(Icon::Stop)
                                .primary().icon_only().tooltip(if running { "停止生成 · Esc" } else { "停止生成" }).disabled(flight.stopping).clicked()) || stop)
                        {
                            flight.stopping = true;
                            flight.run.cancel();
                        }
                        if (running || self.run.is_none()) && self.allowed("chat") {
                            let chat = self.chat_mut();
                            let empty = chat.pictures.busy() || (chat.draft.trim().is_empty() && chat.pictures.empty());
                            let label = if running { "加入队列" } else { "发送" };
                            let clicked = if running {
                                ui.with_theme(t.with_radius(20), |ui| ui.button(label).icon(Icon::ArrowUp)
                                    .icon_only().outline().tooltip(hint).disabled(empty).clicked())
                            } else {
                                ui.with_theme(t.with_radius(20).with_accent(t.foreground), |ui| ui.button(label).icon(Icon::ArrowUp)
                                    .icon_only().primary().tooltip(hint).disabled(empty).clicked())
                            };
                            send = !empty && (clicked || submit);
                        }
                    });
                });
                self.backup_draft(ui, db);
                ui.column().w_fill().px(8).py(6).gap(6).children(|ui| {
                    ui.row().w_fill().items_center().gap(6).children(|ui| {
                        let narrow = ui.available_width() < 520.;
                        let title = super::workspace::project_display_name(&session.cwd);
                        let label = compact(title, if narrow { 12 } else { 24 });
                        let folder = if self.workspace.options { Icon::FolderOpen } else { Icon::Folder };
                        if ui.button(label).icon(folder).small().ghost().disabled(running)
                            .aria_label(if self.workspace.options { "收起选项" } else { "会话选项" })
                            .tooltip(format!("会话选项 · 工作目录与工具\n{}", session.cwd)).clicked() {
                            self.workspace.options = !self.workspace.options;
                        }
                        if !self.reviewing && session.provider != "codex" && !session.cwd.trim().is_empty() && self.chat_mut().use_tools {
                            ui.icon(Icon::Wrench).size(14).text_color(t.accent).tooltip("文件工具与 MCP 已启用，逐次确认");
                        }
                        ui.spacer();
                        if running {
                            if let Some(flight) = &self.run { progress(ui, flight); }
                        } else if let Some(flight) = &self.run {
                            let owner = flight.owner;
                            if ui.button("返回生成中的对话").small().ghost().clicked() { self.select_chat(Some(owner), false); }
                        } else if !self.allowed("chat") {
                            ui.text("对话已关闭，请在设置中开启。").text_sm().muted();
                        } else if let Some(metrics) = self.chat_mut().turns.last().and_then(|turn| turn.metrics.as_ref()) {
                            metrics.status(ui);
                        } else {
                            ui.text(hint).text_sm().muted();
                        }
                    });
                    if self.workspace.options && !running {
                        if let Some(native) = &native {
                            let cwd = if native.cwd.trim().is_empty() { "未记录原工作目录" } else { native.cwd.as_str() };
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.icon(Icon::Folder).size(14).text_color(t.muted_foreground);
                                ui.text(cwd).text_sm().w_fill().truncate().tooltip(cwd);
                            });
                            ui.text("导入会话继续原会话，原工作目录只读。").text_sm().muted().w_fill();
                        } else {
                            changed |= folder(ui, ("ai-chat-folder", key), &mut session.cwd);
                        }
                        let cwd = native.as_ref().map_or(session.cwd.as_str(), |native| native.cwd.as_str());
                        if self.reviewing || session.provider == "codex" || cwd.trim().is_empty() {
                            ui.text(if self.reviewing { "复核草稿不启用工具" } else if session.provider == "codex" { "Codex 仅支持对话，工具已关闭" } else { "选择工作目录后可启用工具" }).text_sm().muted();
                        } else {
                            ui.switch(&mut self.chat_mut().use_tools, "启用工具与 MCP，每次操作单独确认");
                        }
                        let count = self
                            .chat_mut()
                            .turns
                            .iter()
                            .filter(|t| t.successful())
                            .count();
                        ui.text(format!(
                            "发送本次输入和 {count} 轮成功对话，请先移除敏感信息。"
                        ))
                        .text_sm()
                        .muted()
                        .w_fill();
                    }
                });
            });
            if changed {
                if session.provider == "codex" {
                    self.chat_mut().use_tools = false;
                }
                let previous = self.chat_mut().session.replace(session);
                // 保存失败时，下一次发送仍使用原会话的目录和模型。
                if self.active.is_some() && !self.save(db) {
                    self.chat_mut().session = previous;
                    send = false;
                }
            }
            if send && let Err(e) = self.send(db) { self.notice = e; }
            if edited || running {
                let until = if edited { ui.elapsed() + Duration::from_millis(1300) } else { Duration::ZERO };
                ui.local_mut("typing-until", || Duration::ZERO, |last| *last = until);
                if edited { ui.request_repaint(); }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_prompt_keeps_the_four_actions_and_quotes_the_selection() {
        let labels: Vec<&str> = SNIPPET_ACTIONS.iter().map(|(label, _)| *label).collect();
        assert_eq!(labels, ["润色", "改写", "翻译", "总结"]);
        assert_eq!(
            snippet_prompt(SNIPPET_ACTIONS[0].1, "第一行\n第二行"),
            "润色下面这段文字，让表达更通顺准确，保持原意：\n\n> 第一行\n> 第二行\n\n"
        );
    }

    #[test]
    fn filters_non_conversational_models_but_keeps_chat_models() {
        for keep in ["anthropic/claude-sonnet-4-5", "openai/gpt-5", "google/gemini-2.5-pro", "ollama/qwen3"] {
            assert!(is_conversational_model(keep), "{keep} 应保留在候选列表");
        }
        for drop in [
            "openai/text-embedding-3-small",
            "cohere/rerank-v3",
            "openai/omni-moderation-latest",
            "openai/gpt-image-1",
            "google/imagen-3",
            "openai/tts-1",
            "openai/whisper-1",
            "google/veo-3",
            "xiaomi/mimo-speech",
        ] {
            assert!(!is_conversational_model(drop), "{drop} 不应出现在候选列表");
        }
        let mut picker = ModelPicker::default();
        picker.apply_models(vec![
            "openai/gpt-5".into(),
            "openai/text-embedding-3-small".into(),
            "openai/tts-1".into(),
        ]);
        assert_eq!(picker.models, vec!["openai/gpt-5".to_owned()]);
    }
}
