//! 消息阅读区。用户消息靠右，Agent 回答保持无大框正文；历史轮次只读。
pub(super) mod markdown;

use super::{PROVIDERS, Turn, agent_icon, empty_hint, pictures};
use cpui::{IconName as Icon, Ui};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default)]
pub(super) struct View {
    collapsed: HashSet<usize>,
    expanded_files: HashSet<(usize, String)>,
    // 同一轮提问和回答都可能有多段代码，按方向和开围栏位置分别记忆；只存手动覆盖值。
    code_folds: HashMap<(usize, bool, usize), bool>,
    // 只记手动切换过的分组，未操作的轮次跟随当前显示偏好。
    details: HashMap<(usize, &'static str), bool>,
    // 代码块软换行开关，键与 code_folds 一致。
    code_wraps: HashSet<(usize, bool, usize)>,
    // 正文解析与代码分词缓存；键含内容哈希与字号等排版条件，跨帧复用。
    typeset: markdown::Typeset,
    // 最近一次点击复制的代码块，短暂显示「已复制」对勾反馈。
    copied_code: Option<(usize, bool, usize)>,
    // 代码块展开/收起后内容高度变化，冻结滚动位置两帧避免粘底自动跳走。
    scroll_hold: u8,
    /// 父模块在发送新请求前 take，避免消息区自行改变历史。
    pub(super) retry: Option<usize>,
}

impl Turn {
    fn groups(&self, defaults: super::Expand) -> [(&'static str, &[String], bool); 4] {
        [
            ("运行记录", &self.steps, defaults.steps),
            ("思考阶段", &self.thinking, defaults.summary),
            ("思考摘要", &self.summaries, defaults.summary),
            ("工具调用", &self.tools, defaults.tools),
        ]
    }
}

impl View {
    /// 返回是否需把焦点交给输入框。只有用户点击重新编辑才写回空草稿。
    pub(super) fn show(
        &mut self,
        ui: &mut Ui<'_>,
        turns: &[Turn],
        draft: &mut String,
        pictures: &mut pictures::Pictures,
        thumbs: &mut pictures::Thumbs,
        db: &rusqlite::Connection,
        defaults: super::Expand,
        activity: Option<&str>,
    ) -> bool {
        if turns.is_empty() {
            empty_hint(ui, "该对话还没有消息", "可以直接在下方输入问题继续。");
            return false;
        }
        let mut editing = false;
        ui.row()
            .w_fill()
            .flex_wrap()
            .gap(6)
            .items_center()
            .children(|ui| {
                ui.text(format!("{} 轮对话", turns.len())).muted().text_sm();
                ui.spacer();
                if ui.button("全部收起").small().ghost().clicked() {
                    self.collapsed.extend(0..turns.len());
                }
                if ui.button("全部展开").small().ghost().clicked() {
                    self.collapsed.clear();
                    self.code_folds.clear();
                    for (i, turn) in turns.iter().enumerate() {
                        if !turn.changes.is_empty() {
                            self.details.insert((i, "文件列表"), true);
                            self.details.insert((i, "更多文件"), true);
                            self.expanded_files.extend(turn.changes.iter().map(|c| (i, c.path.clone())));
                        }
                        for (key, entries, _) in turn.groups(defaults) {
                            if !entries.is_empty() { self.details.insert((i, key), true); }
                        }
                        for (answer, text) in [(false, turn.question.as_str()), (true, turn.answer.as_str())] {
                            for key in long_block_keys(i, answer, text) {
                                self.code_folds.insert(key, false);
                            }
                        }
                    }
                    self.scroll_hold = 2;
                }
            });
        // CPUI 在手动上翻后暂停跟随，只有用户回到底部才继续跟随新增内容。
        let (_, area) = ui
            .scroll()
            .fill()
            .scrollbar_gutter()
            .stick_to_end()
            .gap(22)
            .children_with_response(|ui| {
                for (i, turn) in turns.iter().enumerate() {
                    let live = activity.is_some() && i + 1 == turns.len();
                    ui.key(i, |ui| {
                        ui.column().w_fill().gap(0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .gap(4)
                                .items_center()
                                .children(|ui| {
                                    let closed = self.collapsed.contains(&i);
                                    let action = if closed { "展开" } else { "收起" };
                                    let scope = fold_scope(turn, live);
                                    let clicked = ui
                                        .button(format!("第 {} 轮", i + 1))
                                        .icon(if closed { Icon::ChevronRight } else { Icon::ChevronDown })
                                        .small()
                                        .ghost()
                                        .aria_label(format!("{action}第 {} 轮消息", i + 1))
                                        .clicked();
                                    if clicked {
                                        if closed {
                                            self.collapsed.remove(&i);
                                        } else {
                                            self.collapsed.insert(i);
                                        }
                                    }
                                    if !live && !turn.error.is_empty() {
                                        ui.badge(if turn.error == "已停止生成" {
                                            "已停止"
                                        } else {
                                            "调用失败"
                                        })
                                        .warning();
                                    }
                                    if closed {
                                        // 折叠后仍需靠问题摘要定位；展开时问题就在下方气泡里，不重复占行。
                                        ui.text(scope.summary)
                                            .text_sm()
                                            .muted()
                                            .w_fill()
                                            .truncate()
                                            .tooltip(&turn.question);
                                    } else {
                                        ui.spacer();
                                    }
                                    ui.text(&scope.detail).text_sm().muted().tooltip(&scope.detail);
                                    if !turn.question.is_empty()
                                        && ui
                                            .button("复制问题")
                                            .icon(Icon::Copy).icon_only().tooltip("复制问题")
                                            .small()
                                            .ghost()
                                            .aria_label("复制用户问题")
                                            .clicked()
                                    {
                                        ui.copy_text(&turn.question);
                                    }
                                    if closed && !turn.answer.is_empty()
                                        && ui
                                            .button("复制回答")
                                            .icon(Icon::Clipboard).icon_only().tooltip("复制回答")
                                            .small()
                                            .ghost()
                                            .aria_label("复制 Agent 回答")
                                            .clicked()
                                    {
                                        ui.copy_text(&turn.answer);
                                    }
                                });
                            let closed = self.collapsed.contains(&i);
                            disclosure(ui, "turn", !closed, |ui| {
                                if !turn.question.is_empty() {
                                    ui.row().w_fill().justify_end().children(|ui| {
                                        let t = ui.theme();
                                        let limit = ui.available_width() * 0.82;
                                        // 主题强调色只掺入一定比例，保持正文对比，又在浅色壁纸上能分辨气泡轮廓。
                                        let bubble = t.accent.mix(t.surface, if t.is_dark() { 0.72 } else { 0.82 });
                                        ui.column()
                                            .max_w(limit)
                                            .px(14).py(10)
                                            .gap(5)
                                            .rounded(14)
                                            .bg(bubble)
                                            .border(1, t.accent.alpha(if t.is_dark() { 0.34 } else { 0.24 }))
                                            .children(|ui| {
                                                if !turn.images.is_empty() {
                                                    ui.row().flex_wrap().items_center().gap(6).children(|ui| {
                                                        for (n, pic) in turn.images.iter().enumerate() {
                                                            thumbs.show(ui, db, pic, n);
                                                        }
                                                    });
                                                }
                                                self.body(ui, i, false, &turn.question);
                                            });
                                    });
                                }
                                ui.column().w_fill().pt(12).gap(9).children(|ui| {
                                    let agent = if turn.provider.is_empty() { "Agent" } else { &turn.provider };
                                    let t = ui.theme();
                                    ui.row().w_fill().gap(7).items_center().children(|ui| {
                                        if let Some((id, name)) = PROVIDERS.iter().find(|(id, _)| *id == turn.provider) {
                                            if !agent_icon::show(ui, id, 16.) {
                                                ui.icon(Icon::Sparkle).size(16).text_color(t.accent);
                                            }
                                            ui.text(*name).font_semibold();
                                        } else {
                                            ui.icon(Icon::Sparkle).size(16).text_color(t.accent);
                                            ui.text(agent).font_semibold();
                                        }
                                        if !turn.effort.is_empty() {
                                            ui.text(format!("思考 · {}", turn.effort)).text_sm().muted()
                                                .tooltip("本轮请求的强度，实际支持范围由模型决定");
                                        }
                                        if !turn.model.is_empty() {
                                            ui.text(&turn.model).text_sm().muted().w_fill().truncate().tooltip(&turn.model);
                                        }
                                    });
                                    self.records(ui, i, turn, live, defaults);
                                    self.body(ui, i, true, &turn.answer);
                                    if !turn.changes.is_empty() { self.changes(ui, i, turn); }
                                    ui.column().w_fill().gap(4).children(|ui| {
                                        if !live && !turn.error.is_empty() {
                                            if turn.error == "已停止生成" {
                                                ui.text("已停止生成，本轮不计入上下文。")
                                                    .muted()
                                                    .w_fill();
                                            } else {
                                                ui.alert(&turn.error).danger().title("调用失败");
                                            }
                                        } else if !live && turn.answer.trim().is_empty() {
                                            ui.text("暂无回复内容").text_sm().muted();
                                        }
                                        ui.row().w_fill().gap(6).items_center().flex_wrap().children(|ui| {
                                            if !turn.answer.is_empty() && ui.button("复制回答").icon(Icon::Copy).icon_only()
                                                .tooltip("复制回答").aria_label("复制 Agent 回答").small().ghost().clicked() {
                                                ui.copy_text(&turn.answer);
                                            }
                                            if !live && !turn.question.is_empty() {
                                                if !turn.successful() {
                                                    if ui
                                                        .button("重新编辑")
                                                        .small()
                                                        .ghost()
                                                        .disabled(!draft.is_empty() || !pictures.empty())
                                                        .aria_label("编辑本轮问题")
                                                        .clicked()
                                                    {
                                                        draft.clone_from(&turn.question);
                                                        pictures.items.clone_from(&turn.images);
                                                        editing = true;
                                                    } else if !draft.is_empty() || !pictures.empty() {
                                                        ui.text("请先处理已有草稿，再重新编辑。")
                                                            .text_sm()
                                                            .muted()
                                                            .w_fill();
                                                    }
                                                }
                                                if turn.successful()
                                                    && ui
                                                        .button("重试回答")
                                                        .icon(Icon::RotateCcw).icon_only().tooltip("重试回答")
                                                        .small()
                                                        .ghost()
                                                        .aria_label("重试本轮回答")
                                                        .clicked()
                                                {
                                                    self.retry = Some(i);
                                                }
                                            }
                                            if turn.elapsed_ms > 0 {
                                                ui.text(format!("{:.1} 秒", turn.elapsed_ms as f64 / 1000.)).text_sm().muted();
                                            }
                                            if let Some(metrics) = &turn.metrics {
                                                metrics.show(ui, &turn.usage);
                                            } else if !turn.usage.is_empty() {
                                                ui.text(&turn.usage).text_sm().muted();
                                            }
                                        });
                                    });
                                });
                            });
                            // 跟随本轮末尾，长回答和整轮折叠都不遮住当前动作。
                            if live && let Some(text) = activity {
                                let t = ui.theme();
                                ui.row().w_fill().gap(7).items_center().py(2).children(|ui| {
                                    ui.icon(Icon::Sparkle).size(14).text_color(t.accent);
                                    ui.text(text).text_sm().muted().w_fill().truncate().tooltip(text);
                                });
                            }
                        });
                    });
                }
            });
        if self.scroll_hold > 0 {
            let offset = ui.scroll_offset(&area);
            ui.set_scroll_offset(&area, offset);
            self.scroll_hold -= 1;
        }
        if !ui.is_scrolled_to_end(&area) && ui.button("回到底部").small().outline().clicked() {
            ui.scroll_to_end(&area);
        }
        editing
    }

    fn records(&mut self, ui: &mut Ui<'_>, i: usize, turn: &Turn, live: bool, defaults: super::Expand) {
        let groups = turn.groups(defaults);
        if groups.iter().all(|(_, entries, _)| entries.is_empty()) { return; }
        let t = ui.theme();
        ui.column().w_fill().gap(2).children(|ui| {
            ui.row().w_fill().flex_wrap().gap(4).items_center().children(|ui| {
                for (name, entries, default) in groups {
                    if entries.is_empty() { continue; }
                    let Some(last) = entries.last() else { continue };
                    let open = self.details.get(&(i, name)).copied().unwrap_or(default);
                    let action = if open { "收起" } else { "展开" };
                    // 按钮名称保留原无障碍名（展开运行记录/工具调用/思考阶段/思考摘要）供辅助技术与既有测试命中，
                    // 可见文本用图标+摘要区分，避免光秃秃的重复小箭头。
                    let aria = if name == "运行记录" {
                        format!("{action} Agent 执行步骤")
                    } else {
                        format!("{action}{name}")
                    };
                    if name == "运行记录" {
                        // 运行记录标题只显示最近一条步骤；折叠时不把内部摘要/思考细节全文铺进按钮标签。
                        let summary: String = if live || open { last.chars().take(36).collect() } else { "运行记录".into() };
                        let suffix = if (live || open) && last.chars().count() > 36 { "…" } else { "" };
                        let text = if live || open {
                            format!("{summary}{suffix} · {} 步", entries.len())
                        } else {
                            format!("{summary} · {} 步", entries.len())
                        };
                        if ui.button(text).icon(Icon::Terminal).icon_end(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                            .small().ghost().aria_label(aria).clicked()
                        {
                            self.details.insert((i, name), !open);
                        }
                    } else {
                        let text = format!("{name} · {} 条", entries.len());
                        if ui.button(text).small().ghost()
                            .icon_end(if open { Icon::ChevronUp } else { Icon::ChevronDown })
                            .aria_label(aria).clicked()
                        {
                            self.details.insert((i, name), !open);
                        }
                    }
                }
            });
            for (name, entries, default) in groups {
                if entries.is_empty() { continue; }
                let open = self.details.get(&(i, name)).copied().unwrap_or(default);
                disclosure(ui, name, open, |ui| {
                    // 左侧竖向轨道与圆点提示这一整段属于上方折叠组；不再重复打印组名。
                    ui.column().w_fill().pl(12).gap(3).children(|ui| {
                        for text in entries.iter() {
                            ui.row().w_fill().gap(7).items_start().children(|ui| {
                                ui.icon(Icon::Circle).size(8).text_color(t.muted_foreground);
                                ui.text(text).text_sm().muted().w_fill();
                            });
                        }
                    });
                });
            }
            // 任一展开组的底部提供收起入口，长记录不必滚回顶部找箭头（对应 Kettu ui-tcc-group__foot）。
            for (name, entries, default) in groups {
                if entries.is_empty() || !self.details.get(&(i, name)).copied().unwrap_or(default) { continue; }
                ui.row().w_fill().pt(2).children(|ui| {
                    if ui.button(format!("收起{name}")).icon(Icon::ChevronUp).small().ghost().clicked() {
                        self.details.insert((i, name), false);
                    }
                });
            }
        });
    }

    fn changes(&mut self, ui: &mut Ui<'_>, i: usize, turn: &Turn) {
        // 同一路径可被多次编辑，统计的是桥接层保留的片段，不是 Git 净增删。
        let mut files = BTreeMap::<&str, Vec<&super::Change>>::new();
        for change in &turn.changes { files.entry(&change.path).or_default().push(change); }
        let t = ui.theme();
        let key = (i, "文件列表");
        let mut visible = self.details.get(&key).copied().unwrap_or(true);
        ui.column().w_fill().rounded(12).bordered().bg(t.surface.mix(t.background, 0.3)).p(8).gap(0).children(|ui| {
            ui.row().w_fill().gap(8).items_center().children(|ui| {
                if ui.button(format!("{} 个文件有改动", files.len())).ghost()
                    .icon(if visible { Icon::ChevronDown } else { Icon::ChevronRight })
                    .tooltip(if visible { "收起文件列表" } else { "展开文件列表" }).clicked() {
                    visible = !visible;
                    self.details.insert(key, visible);
                }
                counts(ui, turn.changes.iter());
                if turn.changes.iter().any(|c| c.truncated) { ui.badge("部分差异").warning(); }
            });
            disclosure(ui, "文件列表", visible, |ui| {
                ui.separator();
                let more = (i, "更多文件");
                let all = self.details.get(&more).copied().unwrap_or(false);
                let total = files.len();
                for (path, edits) in files.into_iter().take(if all { total } else { 3 }) {
                    ui.key(path, |ui| {
                        let file = (i, path.to_owned());
                        let mut open = self.expanded_files.contains(&file);
                        let (toggle, row) = ui.row().w_fill().items_center().gap(7).pr(6).rounded(6)
                            .hover(|s| s.bg(t.muted)).children_with_response(|ui| {
                                let action = if open { "收起代码差异" } else { "展开代码差异" };
                                let toggle = ui.button(action).icon(if open { Icon::ChevronDown } else { Icon::ChevronRight })
                                    .small().ghost().icon_only().tooltip(format!("{action} · {path}")).clicked();
                                ui.icon(Icon::FileCode).size(15).text_color(t.accent);
                                ui.text(path).w_fill().truncate().tooltip(path);
                                counts(ui, edits.iter().copied());
                                toggle
                            });
                        if row.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                        if toggle || row.clicked() {
                            open = !open;
                            if open { self.expanded_files.insert(file); } else { self.expanded_files.remove(&file); }
                        }
                        disclosure(ui, "代码差异", open, |ui| {
                            for change in edits { change.show(ui); }
                        });
                    });
                }
                if total > 3 {
                    let label = if all { "收起其余文件".into() } else { format!("再显示 {} 个文件", total - 3) };
                    if ui.button(label).small().ghost().icon(if all { Icon::ChevronUp } else { Icon::ChevronDown }).clicked() {
                        self.details.insert(more, !all);
                    }
                }
            });
        });
    }

    fn body(&mut self, ui: &mut Ui<'_>, turn: usize, answer: bool, text: &str) {
        let mut cursor = 0;
        while let Some(block) = next_block(&text[cursor..]) {
            markdown::prose_cached(ui, &mut self.typeset, block.before);
            let key = (turn, answer, cursor + block.before.len());
            ui.key(key, |ui| {
                let t = ui.theme();
                let lang_label = {
                    let mapped = markdown::display_language(block.language);
                    if mapped.is_empty() {
                        block.language
                    } else {
                        mapped
                    }
                };
                let (line_count, hidden_lines, preview_code) = code_preview(block.code);
                let foldable = block.closed && line_count > FOLD_OVER;
                // 已闭合的长代码默认折到前 7 行；未闭合的流式块不自动折，短块仍可手动收起。
                let folded = self
                    .code_folds
                    .get(&key)
                    .copied()
                    .unwrap_or(foldable);
                let wrapping = self.code_wraps.contains(&key);
                let card_bg = markdown::code_background(&t);
                let header_bg = card_bg.mix(t.foreground, if t.is_dark() { 0.035 } else { 0.025 });
                let card_edge = t.border.mix(t.muted_foreground, if t.is_dark() { 0.22 } else { 0.10 });
                let copied = self.copied_code == Some(key);
                // 对应 Kettu .block-frame：外层卡片统一圆角、细边与唯一底色，顶栏独立 rounded_t，正文布局保持透明避免重复铺底遮边。
                ui.column()
                    .w_fill()
                    .gap(0)
                    .border(1, card_edge)
                    .rounded(10)
                    .bg(card_bg)
                    .children(|ui| {
                        ui.row()
                            .w_fill()
                            .bg(header_bg)
                            .rounded_t(9)
                            .px(12)
                            .py(5)
                            .flex_wrap()
                            .gap(8)
                            .items_center()
                            .children(|ui| {
                                ui.icon(Icon::Code).size(14).text_color(t.muted_foreground);
                                ui.text(lang_label).mono().text_sm().muted();
                                ui.text(format!("{line_count} 行")).text_sm().muted();
                                if !block.closed {
                                    ui.text("接收中").text_sm().muted();
                                } else if foldable && folded {
                                    ui.text(format!("已折叠 · 预览前 {FOLDED_LINES} 行"))
                                        .text_sm()
                                        .text_color(t.accent)
                                        .tooltip("代码已折叠为预览，点击右侧箭头或底部按钮展开全文");
                                }
                                ui.spacer();
                                let fold_label = if folded { "展开代码" } else { "收起代码" };
                                if ui
                                    .button(fold_label)
                                    .icon(if folded { Icon::ChevronDown } else { Icon::ChevronUp })
                                    .icon_only()
                                    .tooltip(fold_label)
                                    .small()
                                    .ghost()
                                    .clicked()
                                {
                                    self.code_folds.insert(key, !folded);
                                    self.scroll_hold = 2;
                                }
                                let wrap_tip = if wrapping { "关闭自动换行" } else { "自动换行" };
                                if ui
                                    .button("切换代码换行")
                                    .icon(if wrapping { Icon::AlignLeft } else { Icon::ReturnKey })
                                    .icon_only()
                                    .tooltip(wrap_tip)
                                    .small()
                                    .ghost()
                                    .clicked()
                                {
                                    if wrapping {
                                        self.code_wraps.remove(&key);
                                    } else {
                                        self.code_wraps.insert(key);
                                    }
                                }
                                if ui
                                    .button(if copied { "已复制" } else { "复制代码" })
                                    .icon(if copied { Icon::Check } else { Icon::Copy })
                                    .icon_only()
                                    .tooltip(if copied { "已复制代码" } else { "复制代码" })
                                    .small()
                                    .ghost()
                                    .aria_label("复制代码块")
                                    .clicked()
                                {
                                    ui.copy_text(block.code);
                                    self.copied_code = Some(key);
                                }
                            });
                        if folded && foldable {
                            markdown::code_block_mode_cached(ui, &mut self.typeset, block.language, preview_code, wrapping);
                            // Kettu .block-frame-fold[data-folded]：透明到卡片底色的渐变提示下方还有隐藏行。
                            ui.column()
                                .w_fill()
                                .h(22)
                                .mt(-22)
                                .bg_gradient(cpui::Gradient::linear(
                                    180.0,
                                    card_bg.alpha(0.0),
                                    card_bg,
                                ))
                                .children(|_| {});
                            ui.row().w_fill().justify_center().pb(8).pt(1).children(|ui| {
                                let clicked = ui.with_theme(t.with_radius(999), |ui| {
                                    ui.button(format!("再显示 {hidden_lines} 行")).small().outline().clicked()
                                });
                                if clicked {
                                    self.code_folds.insert(key, false);
                                    self.scroll_hold = 2;
                                }
                            });
                        } else if !folded {
                            markdown::code_block_mode_cached(ui, &mut self.typeset, block.language, block.code, wrapping);
                            if foldable {
                                ui.row().w_fill().justify_center().py(6).children(|ui| {
                                    let clicked = ui.with_theme(t.with_radius(999), |ui| {
                                        ui.button("收起").small().outline().clicked()
                                    });
                                    if clicked {
                                        self.code_folds.insert(key, true);
                                        self.scroll_hold = 2;
                                    }
                                });
                            }
                        }
                    });
            });
            cursor += block.consumed;
        }
        markdown::prose_cached(ui, &mut self.typeset, &text[cursor..]);
    }
}

fn counts<'a>(ui: &mut Ui<'_>, edits: impl Iterator<Item = &'a super::Change>) {
    let t = ui.theme();
    let rows = |s: &str| if s.is_empty() { 0 } else { s.split('\n').count() };
    let (added, removed) = edits.fold((0, 0), |(a, r), c| (a + rows(&c.after), r + rows(&c.before)));
    for (sign, amount, ink) in [("+", added, t.success), ("−", removed, t.danger)] {
        if amount > 0 {
            ui.text(format!("{sign}{amount}")).mono().text_sm().text_color(ink.mix(t.foreground, 0.2))
                .tooltip("按本轮各次编辑显示的差异行累计，并非 Git 净变化");
        }
    }
}

impl super::Change {
    pub(super) fn show(&self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        ui.column().w_fill().gap(0).rounded(6).bordered().p(2).children(|ui| {
            if self.truncated { ui.badge("部分差异").warning(); }
            for (sign, text, color) in [("−", &self.before, t.danger), ("+", &self.after, t.success)] {
                if text.is_empty() { continue; }
                let bg = t.surface.mix(color, if t.is_dark() { 0.18 } else { 0.10 });
                for (index, line) in text.split('\n').enumerate() {
                    ui.row().w_fill().px(9).py(2).gap(8).items_start().bg(bg).children(|ui| {
                        ui.text(format!("{} {sign}", self.start.saturating_add(index))).mono().text_sm();
                        ui.text(line).mono().text_sm().w_fill();
                    });
                }
            }
        });
    }
}

impl super::Metrics {
    fn show(&self, ui: &mut Ui<'_>, usage: &str) {
        if let (Some(input), Some(output)) = (self.input, self.output) {
            ui.text(format!("{} Token", input.saturating_add(output))).text_sm().muted()
                .tooltip(format!("{input} 输入 / {output} 输出，缓存已计入输入"));
        } else if !usage.is_empty() {
            ui.text(usage).text_sm().muted();
        }
        if let Some(read) = self.cache_read {
            let rate = self.input.filter(|&n| n > 0).map(|n| format!(" · {:.1}%", 100. * read as f64 / n as f64)).unwrap_or_default();
            ui.text(format!("缓存读 {read}{rate}")).text_sm().muted().tooltip("缓存读取量占本轮累计输入的比例");
        }
        if let Some(write) = self.cache_write { ui.text(format!("缓存写 {write}")).text_sm().muted(); }
        if let (Some(used), Some(limit)) = (self.context_used, self.context_limit) {
            ui.text(format!("上下文 {used}/{limit}")).text_sm().muted().tooltip("最后一次模型调用的上下文用量与容量");
        }
        ui.text(format!("MCP {}", self.mcp)).text_sm().muted().tooltip("本轮批准启用的服务数，不代表连接成功");
    }
}

/// 按会话、轮次和代码块隔离高度。只裁剪外层，保留收起反向动画；
/// reveal 在收起时立即停止命中，过渡中的复制、编辑按钮不会误触。
fn disclosure(ui: &mut Ui<'_>, key: &'static str, open: bool, body: impl FnOnce(&mut Ui<'_>)) {
    ui.key(key, |ui| {
        let full = ui.local("height", || 0.0_f32);
        let measured = ui.reveal("body", open).children(|ui, shown| {
            let mut clip = ui.column().w_fill();
            if shown < 1.0 {
                clip = clip.h(full * shown).overflow_hidden();
            }
            clip.children(|ui| {
                let (_, content) = ui
                    .column()
                    .w_fill()
                    .pt(6)
                    .gap(6)
                    .opacity(shown)
                    .translate(0, -4.0 * (1.0 - shown))
                    .children_with_response(body);
                content.rect().h
            })
        });
        if let Some(height) = measured.filter(|&h| h > 0.0 && h != full) {
            ui.local_mut("height", || height, |last| *last = height);
        }
    });
}

const FOLD_OVER: usize = 20;
const FOLDED_LINES: usize = 7;

struct FoldScope {
    summary: String,
    detail: String,
}

/// 把多行问题压成一行，折叠后仍能用问题摘要定位。
fn fold_scope(turn: &Turn, live: bool) -> FoldScope {
    let source = if turn.question.trim().is_empty() {
        turn.answer.as_str()
    } else {
        turn.question.as_str()
    };
    let mut chars = source.trim().chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c });
    let mut summary: String = chars.by_ref().take(28).collect();
    if chars.next().is_some() {
        summary.push('…');
    }
    if summary.is_empty() {
        summary.push_str("（空消息）");
    }
    let mut parts = Vec::new();
    if turn.elapsed_ms > 0 {
        parts.push(format!("{:.1}s", turn.elapsed_ms as f64 / 1000.));
    }
    let steps = turn.steps.len() + turn.thinking.len() + turn.summaries.len() + turn.tools.len();
    if steps > 0 {
        parts.push(format!("{steps} 条记录"));
    }
    if !turn.answer.trim().is_empty() {
        parts.push(format!("回答 {} 字", turn.answer.chars().count()));
    } else if !live {
        parts.push("无回答".into());
    }
    if !turn.changes.is_empty() {
        parts.push(format!("{} 个文件改动", turn.changes.iter().map(|c| c.path.as_str()).collect::<HashSet<_>>().len()));
    }
    FoldScope { summary, detail: parts.join(" · ") }
}

/// 与 Kettu `_8` 同口径：去掉闭合围栏前末尾一个换行后统计行数，折叠时截到第 7 行末尾（含换行）。
fn code_preview(code: &str) -> (usize, usize, &str) {
    let body = code.strip_suffix("\r\n").or_else(|| code.strip_suffix('\n')).unwrap_or(code);
    let line_count = if body.is_empty() { 1 } else { body.split('\n').count() };
    if line_count <= FOLDED_LINES {
        return (line_count, 0, code);
    }
    let cut = code
        .match_indices('\n')
        .nth(FOLDED_LINES - 1)
        .map_or(code.len(), |(at, _)| at + 1);
    (line_count, line_count - FOLDED_LINES, &code[..cut])
}

/// 超过 20 个逻辑行的代码块键，供「全部展开」只在点击时展开已有块。
fn long_block_keys(turn: usize, answer: bool, text: &str) -> Vec<(usize, bool, usize)> {
    let mut keys = Vec::new();
    let mut cursor = 0;
    while let Some(block) = next_block(&text[cursor..]) {
        if block.closed && code_preview(block.code).0 > FOLD_OVER {
            keys.push((turn, answer, cursor + block.before.len()));
        }
        cursor += block.consumed;
    }
    keys
}

struct Block<'a> {
    before: &'a str,
    language: &'a str,
    code: &'a str,
    consumed: usize,
    closed: bool,
}

/// 扫描行首反引号或波浪线围栏。直接借用原文切片，保留缩进和换行；
/// 流式未闭合时先显示已收到的部分，后续追加不改变该块的折叠键。
fn next_block(text: &str) -> Option<Block<'_>> {
    let mut offset = 0;
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        let start = offset;
        offset += line.len();
        let left = line.trim_start_matches(' ');
        if line.len() - left.len() > 3 || !(left.starts_with("```") || left.starts_with("~~~")) {
            continue;
        }
        let marker = left.as_bytes()[0] as char;
        let info = left.trim_start_matches(marker);
        if marker == '`' && info.contains('`') {
            continue;
        }
        let width = left.len() - info.len();
        let body = offset;
        let mut end = text.len();
        let mut closed = false;
        for candidate in lines {
            let pos = offset;
            offset += candidate.len();
            let stripped = candidate.trim_start_matches(' ');
            let rest = stripped.trim_start_matches(marker);
            if candidate.len() - stripped.len() <= 3
                && stripped.len() - rest.len() >= width
                && rest.trim().is_empty()
            {
                end = pos;
                closed = true;
                break;
            }
        }
        return Some(Block {
            before: &text[..start],
            language: info
                .split_whitespace()
                .next()
                .filter(|s| s.len() <= 24)
                .unwrap_or("代码"),
            code: &text[body..end],
            consumed: offset,
            closed,
        });
    }
    None
}

#[test]
fn fences_preserve_raw_content_and_accept_streaming_tail() {
    let input = "前言 `a`\r\n````rust\r\n  第一行\r\n```\r\n````\r\n正文\n~~~py\n  print(2)";
    let first = next_block(input).unwrap();
    assert_eq!(first.before, "前言 `a`\r\n");
    assert_eq!(first.language, "rust");
    assert_eq!(first.code, "  第一行\r\n```\r\n");
    let second = next_block(&input[first.consumed..]).unwrap();
    assert_eq!(second.before, "正文\n");
    assert_eq!(second.code, "  print(2)");
    assert_eq!(first.consumed + second.consumed, input.len());
    assert!(next_block("```单行```\n    ```\n").is_none());
}
