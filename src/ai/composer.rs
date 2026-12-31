//! 输入面板只改当前会话；未发送的新对话和复核草稿都不入库。
use super::{Assistant, NativeSession, PROVIDERS, Session, Settings, agent_icon, editor::Editor, pictures::Source, runtime};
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

/// 输入区跨帧复用的就地 Markdown 编辑器。
#[derive(Default)]
pub(super) struct Composer {
    editor: Editor,
}

impl Composer {
    #[cfg(test)]
    pub(super) fn editor_scroll_row(&self) -> usize {
        self.editor.scroll_row()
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
                Ok(Ok(models)) => self.models = models,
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
    ) -> bool {
        self.ensure_agents();
        // 已导入会话只认原 Agent；普通会话沿用当前会话保存的选择。
        let provider = native.map_or(session.provider.as_str(), |native| native.provider.as_str());
        let model = if session.model.is_empty() { "默认模型" } else { &session.model };
        let effort = if session.effort.is_empty() { String::new() } else { format!(" · {}", session.effort) };
        let name = PROVIDERS.iter().find(|(id, _)| *id == provider).map_or("Agent", |p| p.1);
        let status = self.presence.summary(provider);
        let label = format!("{name} · {model}{effort}\n{status}");
        let short = if ui.available_width() < 520. { model.rsplit('/').next().unwrap_or(model) } else { model };
        let short = compact(short, if ui.available_width() < 520. { 14 } else { 30 });
        let mut trigger_button = ui.button(format!("{name}  {short}{effort}"))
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
                ui.text("仅当前对话 · 按模型能力生效").text_sm().muted().w_fill();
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

fn compact(value: &str, limit: usize) -> String {
    let mut chars = value.chars();
    let mut label: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() { label.push('…'); }
    label
}

fn input_surface(t: Theme) -> Color {
    t.surface.mix(t.foreground, if t.is_dark() { 0.055 } else { 0.015 })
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
            ui.canvas(14, 14).pointer_events_none().paint(|p| {
                use std::f32::consts::{FRAC_PI_2, TAU};
                p.circle((7., 7.), 5., 2., ink.alpha(0.28));
                let mut arc = cpui::Path::new();
                arc.arc((7., 7.), 5., -FRAC_PI_2, TAU * fraction.min(1.) as f32 - FRAC_PI_2);
                p.stroke_path(&arc, cpui::StrokeStyle::new(2.), accent);
            });
            ui.text(format!("{:.0}%", 100. * fraction)).text_sm().muted()
                .tooltip(format!("末次调用上下文 {used} / {limit}"));
        }
    }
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

    pub(super) fn queued_messages(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let Some(owner) = self.active else { return };
        let chat = &self.history[owner];
        let count = chat.queue.len();
        if count == 0 { return; }
        let t = ui.theme();
        let (expanded, last_hover) = ui.local("queue-open", || (false, None::<Duration>));
        let open = count > 1 && expanded;
        let depth = if open { 0 } else { (count - 1).min(2) as i32 };
        let can_edit = chat.draft.is_empty() && chat.pictures.empty();
        let (mut edit, mut discard, mut resume, mut toggle) = (None, None, false, false);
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
                    ui.row().rounded_full().px(6).bg(t.surface).bordered().children(|ui| {
                        ui.text(n.to_string()).text_sm().muted();
                    });
                    ui.text(message.text.trim().lines().next().unwrap_or("图片"))
                        .w_fill().text_sm().truncate().tooltip(&message.text);
                    if !message.images.is_empty() { ui.text(format!("{} 个附件", message.images.len())).text_sm().muted(); }
                    if index == 0 && chat.queue_paused {
                        ui.text("已暂停").text_sm().muted();
                        resume = ui.button("继续").small().ghost().disabled(self.busy()).clicked();
                    }
                    if index == 0 && count > 1 && ui.button(format!("{count} 条排队"))
                        .icon_end(if open { Icon::ChevronDown } else { Icon::ChevronUp }).small().ghost().clicked() {
                        toggle = true;
                    }
                    if actions && ui.button(format!("编辑排队消息 {n}")).icon(Icon::Undo).small().ghost().icon_only()
                        .disabled(!can_edit).tooltip(if can_edit { "撤回到输入框重新编辑" } else { "请先处理当前草稿" }).clicked() { edit = Some(index); }
                    if actions && ui.button(format!("移出排队消息 {n}")).icon(Icon::Close).small().ghost().icon_only()
                        .tooltip("移出队列").clicked() { discard = Some(index); }
                });
            }
        });
        // 整组命中区含按钮和卡片间隙，移出后延迟收起，避免移到操作按钮时闪回叠卡。
        let inside = ui.input().pointer.is_some_and(|(x, y)| area.rect().contains(x, y));
        let now = ui.elapsed();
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
        if let Some(i) = edit.or(discard) {
            let chat = &mut self.history[owner];
            if let Some(item) = chat.queue.remove(i) && edit.is_some() {
                chat.draft = item.text;
                chat.pictures.items = item.images;
                self.focus_input = true;
            }
            if chat.queue.is_empty() { chat.queue_paused = false; }
        } else if resume {
            self.send_queued(db, owner);
        }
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
            let running = self.run.as_ref().is_some_and(|r| Some(r.owner) == self.active);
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
                    let mut notice = std::mem::take(&mut self.notice);
                    let (chat, thumbs) = self.current_and_thumbs();
                    chat.pictures.tray(ui, thumbs, db, &mut notice);
                    self.notice = notice;
                    // 自定义编辑区会自己处理 Enter 换行。用上帧的控件标识同时确认当前焦点，避免截获搜索框和输入法选词。
                    let previous: Option<cpui::Response> = ui.local("chat-editor", || None);
                    let input = ui.input();
                    // 悬停提示也会占用 Esc，编辑器仍持有焦点时允许一次按键停止当前轮。
                    let escape = ui.key_pressed(Key::Escape)
                        || previous.is_some_and(|editor| ui.key_pressed_on(&editor, Key::Escape));
                    let submit = input.preedit.is_empty() && !input.shift
                        && !input.shortcuts.contains(&Shortcut::new(Key::Enter).shift())
                        && previous.is_some_and(|editor| ui.key_pressed_on(&editor, Key::Enter))
                        && ui.take_key(Key::Enter);
                    let stop = running && escape && ui.input().preedit.is_empty() && ui.take_key(Key::Escape);
                    let draft = match self.active {
                        Some(i) => &mut self.history[i].draft,
                        None if self.reviewing => &mut self.review_chat.draft,
                        None => &mut self.new_chat.draft,
                    };
                    let editor = self.composer.editor.show(
                        ui,
                        draft,
                        "输入问题，或从工具台带入复核草稿",
                        key,
                    );
                    ui.local_mut("chat-editor", || None, |last| *last = Some(editor.response));
                    edited = editor.changed && ui.theme().motion > 0. && !running;
                    if editor.pasted && let Some(image) = ui.clipboard_image() {
                        self.add_images(vec![Source::Paste(image.into_png())]);
                    }
                    if std::mem::take(&mut self.focus_input) {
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
                            self.draft_mut().clear();
                            self.chat_mut().pictures = Default::default();
                            self.focus_input = true;
                            self.notice.clear();
                        }
                        ui.spacer();
                        if !running {
                            changed |= self.picker.show(ui, &mut session, &self.settings, native.as_ref(), key);
                        }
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
