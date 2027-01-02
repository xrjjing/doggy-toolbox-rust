use super::*;
use cpui::{Color, CursorIcon, Motion};

// 展示文案和图标不参与路由，入口、分类及排序仍以 TOOLS 为准。
fn detail(key: &str) -> (Icon, &'static str) {
    use Icon::*;
    match key {
        "base64" => (FileBinary, "文本与 Base64 互转"),
        "url" => (Link, "批量处理网址转义"),
        "uuid" => (Shuffle, "批量生成 UUID v4"),
        "hash" => (Hash, "计算文本摘要"),
        "time" => (Clock, "日期与时间戳互转"),
        "json" => (Braces, "格式化、压缩与校验"),
        "text" => (AlignLeft, "按行整理文本"),
        "unicode" => (WholeWord, "字符转义与还原"),
        "radix" => (Sigma, "在不同进制间换算"),
        "naming" => (Type, "驼峰、下划线等命名"),
        "jwt" => (FileKey, "查看载荷或签发令牌"),
        "hmac" => (ShieldCheck, "生成消息认证码"),
        "html-entity" => (Code, "转义 HTML 特殊字符"),
        "charcount" => (ListOrdered, "统计字数与行数"),
        "text-sort" => (Sort, "调整文本行的顺序"),
        "mask" => (EyeOff, "隐藏文本中的敏感信息"),
        "regex" => (Regex, "查看表达式匹配结果"),
        "sql" => (Database, "整理 SQL 语句"),
        "csv" => (FileData, "CSV 与 JSON 互转"),
        "markdown" => (Markdown, "生成 HTML"),
        "color" => (Palette, "换算颜色表示方式"),
        "cron" => (AlarmClock, "查看定时任务触发时间"),
        "password" => (Key, "按长度和字符集生成"),
        "json-schema" => (FileJson, "从样例推断字段结构"),
        "jsonpath" => (FileSearch, "按路径提取 JSON 数据"),
        "toml" => (FileConfig, "读取配置并转为 JSON"),
        "ua" => (Monitor, "识别浏览器和系统"),
        "ip" => (Globe, "查看地址格式与类型"),
        "b64hex" => (ArrowLeftRight, "识别并转换字节编码"),
        "datecalc" => (Calendar, "计算日期偏移与间隔"),
        "data-convert" => (KeyValue, "转换 key=value 文本"),
        "qrcode" => (Modules, "将文本编码为二维码"),
        "img-base64" => (Image, "图片编码与预览"),
        "rsa" => (LockKeyhole, "公钥加密与私钥解密"),
        "websocket" => (Plug, "连接服务并收发消息"),
        "mock" => (Flask, "生成测试样例数据"),
        "diff" => (FileDiff, "逐行查看两段文字差异"),
        "crypto" => (Lock, "使用密钥加密与解密"),
        "git" => (GitBranch, "按操作组合 Git 参数"),
        "docker" => (FileDocker, "组合容器命令参数"),
        "docker-service" => (Containers, "生成服务管理命令"),
        "docker-swarm" => (Server, "生成集群管理命令"),
        "nginx" => (FileConfig, "生成服务器配置片段"),
        "curl" => (Terminal, "将请求转换为代码"),
        "excel" => (Table, "粘贴表格并指定列类型"),
        "translate" => (Globe, "全文翻译与选中内容翻译"),
        "timer" => (AlarmClock, "跨页面运行的倒计时"),
        "calculator" => (Sigma, "支持括号和优先级的四则计算"),
        "mcp-config" => (Plug, "校验 MCP 配置并预览转换"),
        "skill-check" => (ShieldCheck, "检查技能目录、文件与压缩包"),
        _ => (Wrench, "打开工具"),
    }
}

// 全局搜索的导航别名：只匹配功能入口，不索引账目、任务正文或音频路径。
fn nav_aliases(key: &str) -> &'static str {
    match key {
        "ledger" => "记账 账本 账单 收支 支出 收入 账户 转账 对账 分类 预算 统计 明细",
        "tasks" => "待办 清单 日历 看板 四象限 番茄钟 专注 成就 todo",
        "audio" => "音频转换 转码 语音合成 tts mp3 wav",
        "video" => "屏保 屏保视频 转码 hevc 屏幕保护 screensaver 2560x1664",
        "usage" => "用量 统计 token 费用 消耗 余额 模型 使用量",
        _ => "",
    }
}

// 全局搜索按空白拆词，大小写不敏感，每个词都要命中（多词 AND）。
fn search_terms(raw: &str) -> Vec<String> {
    raw.split_whitespace().map(str::to_lowercase).filter(|term| !term.is_empty()).collect()
}

fn matches_all(haystack_lower: &str, terms: &[String]) -> bool {
    !terms.is_empty() && terms.iter().all(|term| haystack_lower.contains(term))
}

// 命中区间：逐字符小写并保留原文的字节边界，合并重叠区间后可直接切片高亮。
fn hit_ranges(text: &str, terms: &[String]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    for term in terms {
        let needle: Vec<char> = term.chars().flat_map(char::to_lowercase).collect();
        if needle.is_empty() { continue; }
        let hay: Vec<(usize, usize, char)> = text
            .char_indices()
            .flat_map(|(start, ch)| {
                let end = start + ch.len_utf8();
                ch.to_lowercase().map(move |lower| (start, end, lower))
            })
            .collect();
        if needle.len() > hay.len() { continue; }
        for start in 0..=hay.len() - needle.len() {
            if hay[start..start + needle.len()].iter().zip(&needle).all(|((_, _, c), n)| c == n) {
                ranges.push(hay[start].0..hay[start + needle.len() - 1].1);
            }
        }
    }
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut() && range.start <= last.end {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

impl Desktop {
    pub(super) fn categories(&mut self, ui: &mut Ui<'_>) {
        let mut choices = vec![("", "全部")];
        for &(_, _, group) in TOOLS {
            if !choices.iter().any(|&(key, _)| key == group) {
                let short = match group {
                    "编码与格式转换" => "编码转换", "时间、数据生成与 DevOps" => "时间与开发",
                    "文本与内容处理" => "文本处理", "网络、协议与接口" => "网络接口",
                    "安全与加密" => "安全加密", _ => group,
                };
                choices.push((group, short));
            }
        }
        ui.tabs(&mut self.toolbox.category, &choices).line().aria_label("工具分类");
    }

    /// 离开搜索页时丢弃会话命中缓存并取消项目文件扫描；下个词重新匹配，
    /// 避免沿用归档恢复或新增文件前的旧结果。
    pub(super) fn leave_search(&mut self, ui: &mut Ui<'_>) {
        self.chat_search = (String::new(), Vec::new());
        self.ai.assistant.palette_files("", ui.waker());
    }

    pub(super) fn catalog(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let t = ui.theme();
        let raw = self.query.trim().to_owned();
        // `>` 前缀进入命令模式：只匹配现有导航与工具路由，不查资料、会话或项目文件。
        let command = raw.strip_prefix('>');
        let text = command.unwrap_or(&raw);
        let q = text.trim().to_lowercase();
        let terms = search_terms(text);
        // 命令面板文件快速打开：命令模式与空查询都只清空缓存，不遍历磁盘。
        let waker = ui.waker();
        let file_query = if command.is_some() { "" } else { raw.as_str() };
        let (palette_files, palette_loading) = self.ai.assistant.palette_files(file_query, waker.clone());
        let mut groups: Vec<(&str, Vec<(&str, &str)>)> = vec![];
        if command.is_some() && q.is_empty() {
            // `>` 无后缀只列最近使用的工具，沿用偏好里的最近顺序，最多 8 条。
            let items: Vec<_> = self.prefs.recent.iter()
                .filter_map(|k| TOOLS.iter().find(|t| t.0 == k).map(|t| (t.0, t.1)))
                .take(8)
                .collect();
            if !items.is_empty() { groups.push(("最近使用", items)); }
        } else if q.is_empty() && matches!(self.page.as_str(), "recent" | "favorites") {
            let list = if self.page == "recent" { &self.prefs.recent } else { &self.prefs.favorites };
            let items: Vec<_> = list.iter().filter_map(|k| TOOLS.iter().find(|t| t.0 == k).map(|t| (t.0, t.1))).collect();
            if !items.is_empty() { groups.push(("快速访问", items)); }
        } else {
            for &(key, title, group) in TOOLS {
                if q.is_empty() {
                    if !self.toolbox.category.is_empty() && group != self.toolbox.category { continue; }
                } else if !matches_all(&format!("{key} {title} {group} {}", detail(key).1).to_lowercase(), &terms) { continue; }
                if let Some((_, items)) = groups.iter_mut().find(|g| g.0 == group) {
                    items.push((key, title));
                } else { groups.push((group, vec![(key, title)])); }
            }
        }
        let mut any = !groups.is_empty();
        if !q.is_empty() {
            let mut nav_hits = vec![];
            for &(key, title, icon) in NAV {
                if matches_all(&format!("{key} {title} {}", nav_aliases(key)).to_lowercase(), &terms) {
                    nav_hits.push((key, title, icon));
                }
            }
            let mut lib_hits = Vec::new();
            if command.is_none() && let Some((first, rest)) = terms.split_first() {
                lib_hits = self.toolbox.library.search(first);
                for term in rest {
                    let next = self.toolbox.library.search(term);
                    lib_hits.retain(|(page, id, _)| next.iter().any(|(p, i, _)| p == page && i == id));
                }
            }
            if !nav_hits.is_empty() || !lib_hits.is_empty() {
                any = true;
                ui.column().w_fill().gap(8).p(12).rounded(12)
                    .bg(appearance::frosted_surface(t))
                    .border(1, appearance::frosted_border(t))
                    .shadow(14, 3, appearance::frosted_shadow(t))
                    .children(|ui| {
                        ui.text(if command.is_some() { "快捷入口" } else { "快捷入口与资料" })
                            .text_size(12).font_semibold().muted();
                        ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                            for (key, title, icon) in nav_hits {
                                if ui.button(title).icon(icon).outline().clicked() {
                                    self.navigate(db, key);
                                    return;
                                }
                            }
                            for (page, id, title) in lib_hits {
                                if ui.button(format!("{}  /  {title}", label(&page)))
                                    .icon(Icon::ArrowUpRight).outline().clicked()
                                {
                                    self.toolbox.library.open(&page, &id);
                                    self.navigate(db, &page);
                                    return;
                                }
                            }
                        });
                    });
            }
            // 只在查询词变化时重扫会话，未输入时每帧重绘直接复用上结果；命令模式不查会话。
            if command.is_none() && self.chat_search.0 != raw {
                self.chat_search = (raw.clone(), self.ai.assistant.search_chats(&terms));
            }
            let chat_hits = if command.is_some() { Vec::new() } else { self.chat_search.1.clone() };
            if !chat_hits.is_empty() {
                any = true;
                let mut chosen = None;
                ui.column().w_fill().gap(8).p(12).rounded(12)
                    .bg(appearance::frosted_surface(t))
                    .border(1, appearance::frosted_border(t))
                    .shadow(14, 3, appearance::frosted_shadow(t))
                    .children(|ui| {
                        ui.text("会话").text_size(12).font_semibold().muted();
                        ui.column().w_fill().gap(4).children(|ui| {
                            for hit in chat_hits {
                                let index = hit.index;
                                ui.key(("chat-hit", index), |ui| {
                                    let (button_clicked, row) = ui
                                        .row()
                                        .w_fill()
                                        .items_center()
                                        .gap(8)
                                        .px(8)
                                        .py(6)
                                        .rounded(10)
                                        .hover(|s| s.bg(t.muted.alpha(0.3)))
                                        .children_with_response(|ui| {
                                            ui.column().w_fill().gap(2).children(|ui| {
                                                ui.row().w_fill().items_center().gap(6).children(|ui| {
                                                    let ranges = hit_ranges(&hit.title, &terms);
                                                    if ranges.is_empty() {
                                                        ui.text(&hit.title)
                                                            .font_semibold()
                                                            .truncate()
                                                            .w_fill()
                                                            .tooltip(&hit.title);
                                                    } else {
                                                        ui.rich_text::<()>(|rt| {
                                                            let mut at = 0;
                                                            for range in &ranges {
                                                                if at < range.start {
                                                                    rt.text(&hit.title[at..range.start]).font_weight(cpui::FontWeight::SEMIBOLD);
                                                                }
                                                                rt.text(&hit.title[range.start..range.end])
                                                                    .text_color(t.accent)
                                                                    .font_weight(cpui::FontWeight::SEMIBOLD);
                                                                at = range.end;
                                                            }
                                                            if at < hit.title.len() {
                                                                rt.text(&hit.title[at..]).font_weight(cpui::FontWeight::SEMIBOLD);
                                                            }
                                                        })
                                                        .truncate()
                                                        .w_fill()
                                                        .tooltip(&hit.title);
                                                    }
                                                    if hit.archived {
                                                        ui.text("已归档").text_sm().muted();
                                                    }
                                                });
                                                if !hit.snippet.is_empty() {
                                                    let ranges = hit_ranges(&hit.snippet, &terms);
                                                    if ranges.is_empty() {
                                                        ui.text(&hit.snippet)
                                                            .text_sm()
                                                            .muted()
                                                            .truncate()
                                                            .w_fill()
                                                            .tooltip(&hit.snippet);
                                                    } else {
                                                        ui.rich_text::<()>(|rt| {
                                                            let mut at = 0;
                                                            for range in &ranges {
                                                                if at < range.start {
                                                                    rt.text(&hit.snippet[at..range.start]).muted();
                                                                }
                                                                rt.text(&hit.snippet[range.start..range.end])
                                                                    .text_color(t.accent)
                                                                    .font_weight(cpui::FontWeight::SEMIBOLD);
                                                                at = range.end;
                                                            }
                                                            if at < hit.snippet.len() {
                                                                rt.text(&hit.snippet[at..]).muted();
                                                            }
                                                        })
                                                        .text_sm()
                                                        .truncate()
                                                        .w_fill()
                                                        .tooltip(&hit.snippet);
                                                    }
                                                }
                                            });
                                            ui.button(&hit.title)
                                                .icon(Icon::ChevronRight)
                                                .icon_only()
                                                .small()
                                                .ghost()
                                                .aria_label(&hit.title)
                                                .tooltip(&hit.title)
                                                .clicked()
                                        });
                                    if button_clicked || row.clicked() {
                                        chosen = Some(index);
                                    }
                                });
                            }
                        });
                    });
                if let Some(index) = chosen {
                    self.ai.assistant.open_chat(index);
                    self.navigate(db, "chat");
                    return;
                }
            }
            // 项目文件结果复用文件面板的后台限量匹配，加载期间给一行提示；命令模式不列文件。
            if command.is_none() && (palette_loading || !palette_files.is_empty()) {
                any = true;
                let mut chosen = None;
                ui.column().w_fill().gap(8).p(12).rounded(12)
                    .bg(appearance::frosted_surface(t))
                    .border(1, appearance::frosted_border(t))
                    .shadow(14, 3, appearance::frosted_shadow(t))
                    .children(|ui| {
                        ui.text("项目文件").text_size(12).font_semibold().muted();
                        if palette_files.is_empty() {
                            ui.text("正在搜索项目文件…").text_sm().muted();
                        }
                        ui.column().w_fill().gap(4).children(|ui| {
                            for (n, rel) in palette_files.into_iter().enumerate() {
                                ui.key(("file-hit", n), |ui| {
                                    let (button_clicked, row) = ui
                                        .row()
                                        .w_fill()
                                        .items_center()
                                        .gap(8)
                                        .px(8)
                                        .py(6)
                                        .rounded(10)
                                        .hover(|s| s.bg(t.muted.alpha(0.3)))
                                        .children_with_response(|ui| {
                                            ui.icon(Icon::FileCode).size(15).text_color(t.accent);
                                            ui.text(&rel).w_fill().truncate().tooltip(&rel);
                                            ui.button(&rel)
                                                .icon(Icon::ChevronRight)
                                                .icon_only()
                                                .small()
                                                .ghost()
                                                .aria_label(&rel)
                                                .tooltip(&rel)
                                                .clicked()
                                        });
                                    if button_clicked || row.clicked() {
                                        chosen = Some(rel);
                                    }
                                });
                            }
                        });
                    });
                if let Some(rel) = chosen {
                    self.ai.assistant.open_file_in_panel(&rel, waker);
                    self.navigate(db, "chat");
                    return;
                }
            }
        }
        if !any {
            let (icon, title, hint) = if !q.is_empty() { (Icon::Search, "没有匹配的结果", "试试工具名称、用途或资料标题。") }
                else if self.page == "favorites" { (Icon::Star, "还没有收藏", "打开工具后，点击右上角的收藏。") }
                else { (Icon::History, "还没有使用记录", "打开过的工具会按使用时间排列在这里。") };
            ui.column().w_fill().items_center().gap(10).py(48).children(|ui| {
                ui.column().w(48).h(48).rounded(14).items_center().justify_center()
                    .bg(t.accent.alpha(if t.is_dark() { 0.16 } else { 0.1 }))
                    .children(|ui| {
                        ui.icon(icon).size(22).text_color(t.accent);
                    });
                ui.heading(title);
                ui.text(hint).text_sm().muted();
                if ui.button("浏览全部工具").outline().clicked() { self.navigate(db, "home"); }
            });
            return;
        }
        // 常用工具只在首页提到最前；切到具体分类仍显示完整清单。
        if command.is_none() && q.is_empty() && self.page == "home" && self.toolbox.category.is_empty() {
            let mut quick = Vec::new();
            for key in self.prefs.favorites.iter().chain(&self.prefs.recent) {
                if let Some(&item) = groups.iter().flat_map(|(_, items)| items).find(|item| item.0 == key) {
                    if !quick.contains(&item) { quick.push(item); }
                    if quick.len() == 3 { break; }
                }
            }
            if !quick.is_empty() {
                for (_, items) in &mut groups { items.retain(|item| !quick.contains(item)); }
                groups.insert(0, ("常用直达", quick));
            }
        }
        for (group, items) in groups {
            if items.is_empty() { continue; }
            let featured = group == "常用直达";
            let mut card_bg = appearance::frosted_surface(t);
            if featured {
                card_bg = card_bg.mix(t.accent, if t.is_dark() { 0.06 } else { 0.05 }).alpha(card_bg.a);
            }
            let base_border = appearance::frosted_border(t);
            let card_border = if featured {
                base_border.mix(t.accent, if t.is_dark() { 0.34 } else { 0.24 })
            } else {
                base_border
            };
            ui.column().w_fill().gap(8).pt(4).children(|ui| {
                ui.row().w_fill().items_center().gap(8).px(4).children(|ui| {
                    ui.text(group).text_size(14).font_semibold();
                    if !featured { ui.text(items.len()).text_size(12).muted(); }
                });
                ui.grid(if featured { 208 } else { 272 })
                    .w_fill()
                    .gap(4)
                    .p(8)
                    .rounded(14)
                    .bg(card_bg)
                    .border(1, card_border)
                    .shadow(16, 3, appearance::frosted_shadow(t))
                    .children(|ui| {
                        for (key, title) in items {
                            if ui.key(key, |ui| self.tile(ui, key, title, featured)) { self.navigate(db, key); }
                        }
                    });
            });
        }
    }

    fn tile(&self, ui: &mut Ui<'_>, key: &str, name: &str, featured: bool) -> bool {
        let t = ui.theme();
        let (icon, hint) = detail(key);
        let ink = match icon {
            Icon::Clock | Icon::Calendar | Icon::AlarmClock | Icon::Shuffle | Icon::Flask => Color::hex(if t.is_dark() {0xffb366} else {0xc45a0a}),
            Icon::Lock | Icon::LockKeyhole | Icon::Key | Icon::ShieldCheck | Icon::FileKey | Icon::Hash | Icon::EyeOff => Color::hex(if t.is_dark() {0x5bd4a5} else {0x0d7a53}),
            Icon::Braces | Icon::FileJson | Icon::FileSearch | Icon::Code | Icon::KeyValue | Icon::FileConfig => Color::hex(if t.is_dark() {0xb89cff} else {0x6b32d6}),
            _ => t.accent,
        };
        let saved = self.prefs.favorites.iter().any(|v| v == key);
        let used = self.prefs.counts.get(key).copied().unwrap_or(0);
        let title = match key {
            "docker-service" => "Docker Service", "docker-swarm" => "Docker Swarm",
            "curl" => "cURL 解析", "json-schema" => "JSON Schema",
            "data-convert" => "JSON 与键值对", "nginx" => "Nginx 配置", _ => name,
        };
        // 外层固定命中区，内层做轻微抬升与底色反馈；按工具键记录指针状态避免边缘抖动。
        let (over, down) = ui.local("pointer", || (false, false));
        let hover = ui.animate_with("hover", if over { 1. } else { 0. }, Motion::new(0.12));
        let press = ui.animate_with("press", if down { 1. } else { 0. }, Motion::new(0.06));
        let lift = if t.motion > 0. { hover * (1. - press) } else { 0. };
        let card_bg = ink.alpha(0.10 * hover + 0.06 * press);
        let (hit, card) = ui.column().w_fill().translate(0, -1.2 * lift)
            .rounded(12).focus_within(|s| s.border(1, ink))
            .children_with_response(|ui| {
                ui.row().w_fill().min_h(62).px(10).py(8).gap(11).items_center().rounded(10)
                    .bg(card_bg)
                    .children(|ui| {
                        // 无描边柔色图标底，避免在卡片内部形成嵌套框线。
                        ui.column().w(36).h(36).items_center().justify_center().rounded(9)
                            .bg(ink.alpha((if t.is_dark() { 0.16 } else { 0.1 }) + 0.06 * hover))
                            .children(|ui| {
                                ui.icon(icon).size(18).text_color(ink);
                            });
                        ui.column().w_fill().gap(2).children(|ui| {
                            ui.row().w_fill().items_center().gap(4).children(|ui| {
                                ui.text(title).text_size(14).font_semibold().truncate().w_fill();
                                if saved {
                                    ui.icon(Icon::Star).size(12).text_color(t.accent);
                                }
                            });
                            let subtitle = if self.page == "recent" && self.query.trim().is_empty() {
                                format!("已用 {} 次 · {hint}", used.max(1))
                            } else if featured && used > 0 {
                                format!("已用 {used} 次 · {hint}")
                            } else {
                                hint.to_owned()
                            };
                            ui.text(subtitle).text_size(12).muted().truncate().w_fill();
                        });
                        // 整卡响应点击，同时保留无障碍按钮入口。
                        ui.column().translate(2. * lift, 0)
                            .opacity(0.45 + 0.55 * hover)
                            .children(|ui| {
                                ui.button(name).icon(Icon::ChevronRight).icon_only().small().ghost()
                                    .aria_label(name).tooltip(format!("{name} · {hint}")).clicked()
                            })
                    })
            });
        let pointer = (card.hovered(), card.pressed());
        if pointer != (over, down) {
            ui.local_mut("pointer", || pointer, |state| *state = pointer);
            ui.request_repaint();
        }
        if card.hovered() { ui.set_cursor(CursorIcon::Pointer); }
        hit || card.clicked()
    }
}

#[test]
fn ledger_groups_narrow_pointer_and_search() {
    use cpui::{Context, Offscreen, accesskit::Role};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.page = "home".into();
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 550., 1.).unwrap();
    assert_eq!(TOOLS.len(), 50);
    ctx.frame(&mut target, &mut window);
    let click = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, role, label: &str| {
        ctx.frame(target, window);
        let nodes = ctx.accessibility().nodes;
        let rect = nodes.iter().find(|(_, n)| n.role()==role && n.label()==Some(label))
            .unwrap_or_else(|| panic!("未找到 {label}，控件：{:?}", nodes.iter().filter_map(|(_,n)| n.label().map(|s|(n.role(),s))).collect::<Vec<_>>())).1.bounds().unwrap();
        println!("点击 {label} {rect:?}");
        assert!(rect.x0 >= 0. && rect.x1 <= 842. && rect.y0 >= 0. && rect.y1 <= 550.);
        ctx.input.pointer = Some((((rect.x0+rect.x1)/2.) as f32, ((rect.y0+rect.y1)/2.) as f32));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(target, window);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    macro_rules! hit { ($role:ident,$label:expr) => {click(&mut ctx,&mut target,&mut window,Role::$role,$label)}; }
    let has = |ctx:&Context, label:&str| ctx.accessibility().nodes.iter().any(|(_,n)| n.label()==Some(label));
    hit!(RadioButton,"猫猫存金罐");
    assert!(!has(&ctx,"命令管理"));
    assert_eq!(window.app.page,"ledger");
    hit!(Link,"记一笔");
    hit!(TextInput,"金额");
    ctx.input.text.push_str("12.34");
    ctx.frame(&mut target, &mut window);
    hit!(Button,"保存记录");
    let data:serde_json::Value=store::get(&window.db,"ledger").unwrap();
    assert_eq!(data["records"][0]["amount"],1234);
    assert_eq!(data["accounts"]["现金"]["balance"],-1234);
    hit!(Link,"账单");
    assert!(has(&ctx,"编辑"));
    hit!(Link,"预算");
    for (field, value) in [("预算名称", "日常"), ("限额（元）", "30.01")] {
        hit!(TextInput, field);
        ctx.input.text.push_str(value);
        ctx.frame(&mut target, &mut window);
    }
    hit!(Button,"添加预算");
    hit!(Button,"编辑预算");
    for (field, value) in [("预算名称", "生活费"), ("限额（元）", "25.02")] {
        hit!(TextInput, field);
        ctx.input.keys.push(cpui::Key::SelectAll);
        ctx.frame(&mut target, &mut window);
        ctx.input.text.push_str(value);
        ctx.frame(&mut target, &mut window);
        assert!(ctx.accessibility().nodes.iter().any(|(_, n)| {
            n.label() == Some(field) && n.value() == Some(value)
        }));
    }
    window.db.execute_batch("PRAGMA query_only=ON").unwrap();
    hit!(Button,"保存预算");
    let old: serde_json::Value = store::get(&window.db, "ledger").unwrap();
    assert_eq!(old["budgets"][0]["amount"], 3001);
    window.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    hit!(Button,"保存预算");
    let saved: serde_json::Value = store::get(&window.db, "ledger").unwrap();
    let mut expected = old;
    expected["budgets"][0]["name"] = "生活费".into();
    expected["budgets"][0]["amount"] = 2502.into();
    assert_eq!(saved, expected);
    hit!(RadioButton,"牛牛待办");
    assert!(!has(&ctx,"记一笔"));
    assert_eq!(window.app.page,"tasks");
    hit!(Link,"日历");
    assert!(has(&ctx,"回到今天"));
    hit!(RadioButton,"猫猫存金罐");
    assert!(has(&ctx,"添加预算"));
    hit!(RadioButton,"牛牛待办");
    assert!(has(&ctx,"回到今天"));
    hit!(Button,"收起导航");
    hit!(Tab,"列表");
    hit!(Button,"展开导航");
    hit!(RadioButton,"狗狗工具箱");
    hit!(Link,"音频工具");
    assert_eq!(window.app.page,"audio");
    assert!(has(&ctx,"选择音频文件"));
    hit!(Tab,"语音合成 TTS");
    assert!(!has(&ctx,"选择音频文件"));
    assert!(ctx.accessibility().nodes.iter().any(|(_,n)| n.role()==Role::MultilineTextInput));
    hit!(Tab,"音频转换");
    assert!(has(&ctx,"选择音频文件"));
    for (query,title,key) in [("预算","记账本","ledger"),("番茄钟","任务管理","tasks"),("tts","音频工具","audio"),("屏保","屏保转码","video")] {
        ctx.input.shortcuts.push(Shortcut::command('k'));
        ctx.frame(&mut target, &mut window);
        ctx.input.text.push_str(query);
        ctx.frame(&mut target, &mut window);
        hit!(Button,title);
        assert_eq!(window.app.page,key);
        assert!(window.app.query.is_empty());
    }
    assert!(window.app.prefs.recent.is_empty());
}

#[test]
fn review_buttons_open_private_drafts_without_sending() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, Role, TreeId}};
    use serde_json::json;
    for (page, expected) in [
        ("base64", "Base64 编解码"), ("commands", "node price.js"), ("prompts", "核对输出"),
        ("http", "example.com/price"), ("credentials", ""), ("jwt", ""),
    ] {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "commands", &json!({"commands":[{"id":"p","title":"运行","lines":["node price.js"]}]})).unwrap();
        store::put(&db, "prompts", &json!({"templates":[{"id":"p","title":"说明","content":"核对输出"}]})).unwrap();
        store::put(&db, "httpCollections", &json!({"requests":[{"id":"p","name":"价格","method":"GET",
            "url":"https://example.com/price?token=private-query","body":{"type":"text","content":"private-body"}}]})).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.navigate(&db, page);
        app.toolbox.library.open(page, "p");
        let mut ctx = Context::new(app.themes().0);
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(1220., 810., 1.).unwrap();
        ctx.frame(&mut target, &mut window);
        let button = ctx.accessibility().nodes.into_iter().find(|(_, n)| n.label() == Some("AI 复核"));
        if expected.is_empty() { assert!(button.is_none(), "{page}"); continue; }
        let (id, _) = button.unwrap_or_else(|| panic!("{page} 缺少复核入口"));
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        for _ in 0..3 { ctx.frame(&mut target, &mut window); }
        assert_eq!(window.app.page, "chat", "{page}: {}", window.app.notice);
        assert!(!window.app.ai.assistant.busy());
        let nodes = ctx.accessibility().nodes;
        let draft = nodes.iter().find(|(_, n)| n.role() == Role::MultilineTextInput).unwrap().1.value().unwrap();
        assert!(draft.contains(expected), "{page} 草稿缺少预期内容");
        assert!(!draft.contains("private-query") && !draft.contains("private-body"));
    }
}

#[test]
fn every_tool_has_a_description() {
    for &(key, _, _) in TOOLS { assert_ne!(detail(key).1, "打开工具", "{key}"); }
}

#[test]
fn usage_entry_is_public_and_searchable() {
    assert!(NAV.iter().any(|&(key, title, _)| key == "usage" && title == "用量统计"));
    assert!(nav_aliases("usage").contains("用量"));
}

#[test]
fn video_entry_is_searchable() {
    assert!(NAV.iter().any(|&(key, title, _)| key == "video" && title == "屏保转码"));
    assert!(nav_aliases("video").contains("屏保"));
}

#[test]
fn search_card_and_back_restore_results_without_recounting() {
    use cpui::{Context, Offscreen, accesskit::Role};

    for (dark, reduced, width) in [(false, false, 1220.), (true, true, 842.)] {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.prefs.reduce_motion = reduced;
        app.page = "home".into();
        let (light, night) = app.themes();
        let mut ctx = Context::new(if dark { night } else { light });
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(width, 660., 1.).unwrap();
        ctx.frame(&mut target, &mut window);
        let bounds = |ctx: &Context, role, label: &str| {
            ctx.accessibility().nodes.iter().find(|(_, n)| n.role() == role && n.label() == Some(label))
                .unwrap_or_else(|| panic!("找不到控件：{label}")).1.bounds().unwrap()
        };
        let home = bounds(&ctx, Role::Link, "全部工具");
        ctx.input.shortcuts.push(Shortcut::command('k'));
        ctx.frame(&mut target, &mut window);
        ctx.input.text.push_str("uuid");
        ctx.frame(&mut target, &mut window);
        assert_eq!(window.app.query, "uuid");
        assert_eq!(home.y0, bounds(&ctx, Role::Link, "全部工具").y0);
        // 点击箭头左侧的卡片正文，不能靠按钮点击掩盖整卡命中失效。
        let arrow = bounds(&ctx, Role::Button, "UUID 生成");
        ctx.input.pointer = Some((arrow.x0 as f32 - 40., ((arrow.y0 + arrow.y1) / 2.) as f32));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut window);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut window);
        assert_eq!(window.app.page, "uuid");
        ctx.input.back = true;
        ctx.frame(&mut target, &mut window);
        assert_eq!(window.app.page, "home");
        assert_eq!(window.app.query, "uuid");
        assert_eq!(window.app.prefs.counts["uuid"], 1);
        ctx.input.push_key(Key::Escape);
        ctx.frame(&mut target, &mut window);
        assert!(window.app.query.is_empty());
    }
}

#[test]
fn search_finds_ai_chats_opens_chat_and_hides_card_without_hits() {
    use cpui::{Context, Offscreen, Shortcut, accesskit::{Action, ActionRequest, Role, TreeId}};

    let sessions = serde_json::json!([
        {
            "title": "发布检查清单",
            "archived": false,
            "turns": [{
                "question": "如何发布？",
                "answer": "先确认 RUST 所有权机制，再检查发布流程。",
                "provider": "pi", "usage": "", "session": "", "error": ""
            }]
        },
        {
            "title": "旧归档记录",
            "archived": true,
            "turns": [{
                "question": "复核",
                "answer": "归档关键词 UNIQUEWORD 只在归档会话里。",
                "provider": "pi", "usage": "", "session": "", "error": ""
            }]
        }
    ]);
    let load = || {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "aiChatSessions", &sessions).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.page = "home".into();
        (db, app)
    };
    let has_session_card = |ctx: &Context| {
        ctx.accessibility().nodes.iter().any(|(_, n)| {
            n.role() == Role::Label && n.value() == Some("会话")
        })
    };
    let all_text = |ctx: &Context| {
        ctx.accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n")
    };

    for (dark, width) in [(false, 842.), (true, 842.), (false, 480.), (true, 480.)] {
        let (db, app) = load();
        let (light, night) = app.themes();
        let mut ctx = Context::new(if dark { night } else { light });
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(width, 660., 1.).unwrap();
        ctx.frame(&mut target, &mut window);
        ctx.frame(&mut target, &mut window);
        ctx.input.shortcuts.push(Shortcut::command('k'));
        ctx.frame(&mut target, &mut window);
        ctx.input.text.push_str("rust");
        ctx.frame(&mut target, &mut window);
        ctx.frame(&mut target, &mut window);
        assert_eq!(window.app.query, "rust");
        let text = all_text(&ctx);
        assert!(has_session_card(&ctx), "{width}/{dark} 缺少会话卡片\n{text}");
        assert!(text.contains("发布检查清单"), "{width}/{dark} 缺少会话标题\n{text}");
        assert!(text.contains("RUST 所有权机制"), "{width}/{dark} 缺少会话 snippet\n{text}");
        assert!(!text.contains("旧归档记录"), "{width}/{dark} 不应列出未命中会话\n{text}");
        for (_, node) in &ctx.accessibility().nodes {
            if let Some(rect) = node.bounds() {
                assert!(
                    rect.x0 >= -1.5 && rect.x1 <= f64::from(width) + 1.5,
                    "{width}/{dark} 节点越界 {rect:?}: {:?}",
                    node.value().or_else(|| node.label())
                );
            }
        }
        let title_rect = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.value() == Some("发布检查清单"))
            .map(|(_, n)| n.bounds().unwrap())
            .unwrap_or_else(|| panic!("{width}/{dark} 缺少会话标题\n{text}"));
        if width == 480. && dark {
            // 点击标题正文（非箭头按钮）同样应打开会话。
            ctx.input.pointer = Some((
                ((title_rect.x0 + title_rect.x1) / 2.) as f32,
                ((title_rect.y0 + title_rect.y1) / 2.) as f32,
            ));
            ctx.input.pressed = true;
            ctx.input.down = true;
            ctx.frame(&mut target, &mut window);
            ctx.input.down = false;
            ctx.input.released = true;
            ctx.frame(&mut target, &mut window);
            ctx.frame(&mut target, &mut window);
        } else {
            let id = ctx
                .accessibility()
                .nodes
                .iter()
                .find(|(_, n)| n.role() == Role::Button && n.label() == Some("发布检查清单"))
                .unwrap_or_else(|| panic!("{width}/{dark} 缺少会话命中按钮\n{text}"))
                .0;
            assert!(ctx.accessibility_action(ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            }));
            for _ in 0..3 {
                ctx.frame(&mut target, &mut window);
            }
        }
        assert_eq!(window.app.page, "chat", "{width}/{dark}");
        assert_eq!(window.app.ai.assistant.active_chat(), Some(0), "{width}/{dark}");
        assert!(window.app.query.is_empty());
        let opened = all_text(&ctx);
        assert!(opened.contains("发布检查清单") || opened.contains("RUST 所有权机制"), "{width}/{dark} 打开后缺少会话内容\n{opened}");
    }

    // 只匹配工具时不出会话卡片。
    let (db, app) = load();
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    ctx.frame(&mut target, &mut window);
    ctx.frame(&mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    ctx.frame(&mut target, &mut window);
    ctx.input.text.push_str("uuid");
    ctx.frame(&mut target, &mut window);
    ctx.frame(&mut target, &mut window);
    let text = all_text(&ctx);
    assert!(!has_session_card(&ctx), "只匹配工具不应出现会话卡片\n{text}");
    assert!(text.contains("UUID 生成"), "{text}");

    // 归档会话命中带标记，点击后侧栏切到已归档并选中该会话。
    let (db, app) = load();
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    ctx.frame(&mut target, &mut window);
    ctx.frame(&mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    ctx.frame(&mut target, &mut window);
    ctx.input.text.push_str("uniqueword");
    ctx.frame(&mut target, &mut window);
    ctx.frame(&mut target, &mut window);
    let text = all_text(&ctx);
    assert!(has_session_card(&ctx), "{text}");
    assert!(text.contains("旧归档记录") && text.contains("已归档"), "{text}");
    let id = ctx
        .accessibility()
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some("旧归档记录"))
        .unwrap_or_else(|| panic!("缺少归档会话按钮\n{text}"))
        .0;
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    }));
    for _ in 0..3 {
        ctx.frame(&mut target, &mut window);
    }
    assert_eq!(window.app.page, "chat");
    assert_eq!(window.app.ai.assistant.active_chat(), Some(1));
    // 恢复归档后重新搜索同一词，命中标记必须按最新归档状态重算。
    for action in ["更多", "恢复"] {
        let id = ctx.accessibility().nodes.iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some(action))
            .unwrap_or_else(|| panic!("找不到 {action}: {}", all_text(&ctx))).0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        for _ in 0..3 { ctx.frame(&mut target, &mut window); }
    }
    let saved = store::get::<serde_json::Value>(&window.db, "aiChatSessions").unwrap();
    assert_eq!(saved[1]["archived"], false);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    for _ in 0..2 { ctx.frame(&mut target, &mut window); }
    ctx.input.text.push_str("uniqueword");
    for _ in 0..3 { ctx.frame(&mut target, &mut window); }
    assert_eq!(window.app.query, "uniqueword");
    assert!(has_session_card(&ctx), "{}", all_text(&ctx));
    assert!(!all_text(&ctx).contains("已归档"), "{}", all_text(&ctx));
}

#[test]
fn search_terms_and_hit_ranges_cover_multi_word_and_case_insensitive() {
    let terms = search_terms("  Rust   发布 ");
    assert_eq!(terms, vec!["rust".to_string(), "发布".to_string()]);
    let haystack = "先确认 RUST 所有权机制，再检查发布流程。".to_lowercase();
    assert!(matches_all(&haystack, &terms));
    assert!(!matches_all(&haystack, &search_terms("rust 缺失")));
    assert!(!matches_all(&haystack, &[]));
    let text = "发布检查清单：RUST 发布";
    let hit: Vec<&str> = hit_ranges(text, &terms).into_iter().map(|r| &text[r]).collect();
    assert_eq!(hit, vec!["发布", "RUST", "发布"]);
    assert_eq!(hit_ranges("ababa", &["aba".into(), "bab".into()]), vec![0..5]);
    let umlaut = "Übersicht";
    let ranges = hit_ranges(umlaut, &["über".into()]);
    assert_eq!(ranges.len(), 1);
    assert_eq!(&umlaut[ranges[0].clone()], "Über");
}

#[test]
fn multi_word_search_requires_every_term_and_highlights_chat_card() {
    use cpui::{Context, Offscreen, Shortcut};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    store::put(&db, "aiChatSessions", &serde_json::json!([
        {
            "title": "发布检查清单",
            "archived": false,
            "turns": [{"question": "如何发布？", "answer": "先确认 Rust 所有权机制，再检查发布流程。", "provider": "pi", "usage": "", "session": "", "error": ""}]
        },
        {
            "title": "发布流程草稿",
            "archived": false,
            "turns": [{"question": "复核", "answer": "只有发布，没有另一个词。", "provider": "pi", "usage": "", "session": "", "error": ""}]
        }
    ])).unwrap();
    store::put(&db, "commands", &serde_json::json!({"commands":[{"id":"p","title":"运行脚本","lines":["node price.js"]}]})).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.page = "home".into();
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let text = |ctx: &Context| ctx.accessibility().nodes.iter()
        .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string)).collect::<Vec<_>>().join("\n");
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("rust 发布");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = text(&ctx);
    assert_eq!(window.app.query, "rust 发布");
    // 多词分散在标题/正文且顺序与原文不同，每个词都命中才展示会话卡片。
    assert!(rendered.contains("发布检查清单"), "缺少命中会话：{rendered}");
    assert!(rendered.contains("先确认 Rust 所有权机制"), "缺少命中片段：{rendered}");
    assert!(rendered.contains("Rust 所有权"), "高亮组件应保留完整片段：{rendered}");
    assert!(!rendered.contains("发布流程草稿"), "只命中一个词的会话不应出现：{rendered}");
    for (_, node) in &ctx.accessibility().nodes {
        if let Some(rect) = node.bounds() {
            assert!(rect.x0 >= -1.5 && rect.x1 <= 843.5, "节点越界 {rect:?}: {:?}", node.value().or_else(|| node.label()));
        }
    }
    // 工具名与导航别名同样按多词 AND 匹配（词序反转不再依赖连续子串）。
    ctx.input.keys.push(cpui::Key::SelectAll);
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("生成 uuid");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = text(&ctx);
    assert!(rendered.contains("UUID 生成"), "工具应支持多词匹配：{rendered}");
    ctx.input.keys.push(cpui::Key::SelectAll);
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("hevc 屏保");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = text(&ctx);
    assert!(rendered.contains("屏保转码"), "导航入口应支持多词匹配：{rendered}");
    ctx.input.keys.push(cpui::Key::SelectAll);
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("运行 price");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = text(&ctx);
    assert!(rendered.contains("运行脚本"), "资料库条目应支持多词匹配：{rendered}");
}

#[test]
#[ignore = "生成全局搜索会话卡片截图到 target/verification/phase4/search-chat-{light,dark}.png"]
fn search_chat_card_snapshot() {
    use cpui::{Context, Offscreen, Shortcut};
    let sessions = serde_json::json!([
        {
            "title": "发布检查清单",
            "archived": false,
            "turns": [
                {"question": "如何发布？", "answer": "先确认 RUST 所有权机制，再检查发布流程。", "provider": "pi", "usage": "", "session": "", "error": ""},
                {"question": "再加一步", "answer": "把回归用例跑一遍。", "provider": "pi", "usage": "", "session": "", "error": ""}
            ]
        },
        {
            "title": "旧归档记录",
            "archived": true,
            "turns": [{"question": "复核", "answer": "归档关键词 UNIQUEWORD 只在归档会话里。", "provider": "pi", "usage": "", "session": "", "error": ""}]
        }
    ]);
    for (dark, name) in [(false, "light"), (true, "dark")] {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "aiChatSessions", &sessions).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.page = "home".into();
        let (light, night) = app.themes();
        let mut ctx = Context::new(if dark { night } else { light });
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(842., 660., 1.).unwrap();
        ctx.frame(&mut target, &mut window);
        ctx.input.shortcuts.push(Shortcut::command('k'));
        ctx.frame(&mut target, &mut window);
        ctx.input.text.push_str("rust");
        ctx.frame(&mut target, &mut window);
        ctx.frame(&mut target, &mut window);
        let snap = target.snapshot();
        let rgba: Vec<u8> = snap.pixels.iter().flat_map(|p| {
            let [a, r, g, b] = p.to_be_bytes();
            [r, g, b, a]
        }).collect();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase4");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("search-chat-{name}.png")), cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
    }
}

#[test]
fn command_palette_finds_project_file_opens_tab_and_tolerates_missing_cwd() {
    use cpui::{Context, Offscreen, Shortcut, accesskit::{Action, ActionRequest, Role, TreeId}};

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("doggy-palette-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    std::fs::write(dir.join("docs/guide.md"), "alpha needle beta\n").unwrap();
    std::fs::write(dir.join("notes.txt"), "palette-only\n").unwrap();
    let cwd = dir.to_str().unwrap().to_owned();
    let missing = dir.join("missing").to_str().unwrap().to_owned();

    let load = |cwd: &str| {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "aiSettings", &serde_json::json!({ "cwd": cwd })).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.page = "home".into();
        (db, app)
    };
    let text = |ctx: &Context| {
        ctx.accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let wait_for = |ctx: &mut Context,
                    target: &mut Offscreen,
                    window: &mut Window,
                    what: &str| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !text(ctx).contains(what) {
            assert!(std::time::Instant::now() < deadline, "等待 {what:?} 超时：\n{}", text(ctx));
            std::thread::sleep(std::time::Duration::from_millis(10));
            frame(ctx, target, window);
        }
    };

    // 空查询只清空缓存，不启动后台扫描。
    let (db, mut app) = load(&cwd);
    let (empty, loading) = app.ai.assistant.palette_files("  ", cpui::Waker::new(|| {}));
    assert!(empty.is_empty() && !loading, "空查询不应扫描项目文件");
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("guide");
    // 后台扫描启动帧先展示加载提示，结果稍后回填。
    ctx.frame(&mut target, &mut window);
    let pending = text(&ctx);
    assert!(
        pending.contains("项目文件")
            && (pending.contains("正在搜索项目文件") || pending.contains("docs/guide.md")),
        "项目文件搜索应显示加载态或已完成结果：\n{pending}"
    );
    wait_for(&mut ctx, &mut target, &mut window, "docs/guide.md");
    let rendered = text(&ctx);
    assert!(rendered.contains("项目文件"), "缺少项目文件分组：\n{rendered}");
    assert!(!rendered.contains("notes.txt"), "未命中的文件不应出现：\n{rendered}");
    let id = ctx
        .accessibility()
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some("docs/guide.md"))
        .unwrap_or_else(|| panic!("缺少文件命中按钮：\n{rendered}"))
        .0;
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    }));
    for _ in 0..3 {
        frame(&mut ctx, &mut target, &mut window);
    }
    assert_eq!(window.app.page, "chat");
    assert!(window.app.query.is_empty());
    wait_for(&mut ctx, &mut target, &mut window, "关闭 guide.md");
    assert!(text(&ctx).contains("guide.md"), "标签栏缺少文件名");

    // 从已打开文件的对话页重新搜索并点「退出搜索」，回对话页后新增匹配文件；
    // 对话页不渲染 catalog，不能靠空查询清缓存，重搜同一词应重新扫描并列出新增文件。
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("guide");
    frame(&mut ctx, &mut target, &mut window);
    wait_for(&mut ctx, &mut target, &mut window, "docs/guide.md");
    let id = ctx
        .accessibility()
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some("退出搜索"))
        .unwrap_or_else(|| panic!("缺少退出搜索按钮：\n{}", text(&ctx)))
        .0;
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click,
        target_tree: TreeId::ROOT,
        target_node: id,
        data: None,
    }));
    for _ in 0..3 {
        frame(&mut ctx, &mut target, &mut window);
    }
    assert!(window.app.query.is_empty(), "退出搜索应清空查询词");
    assert_eq!(window.app.page, "chat");
    std::fs::write(dir.join("docs/guide-new.md"), "gamma\n").unwrap();
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("guide");
    frame(&mut ctx, &mut target, &mut window);
    wait_for(&mut ctx, &mut target, &mut window, "docs/guide-new.md");
    let rendered = text(&ctx);
    assert!(rendered.contains("docs/guide.md"), "原命中文件不应丢失：\n{rendered}");

    // 有 cwd 但无命中、cwd 不存在两种情况下均不崩溃，也不出现项目文件分组。
    for cwd in [cwd.clone(), missing] {
        let (db, app) = load(&cwd);
        let (light, _) = app.themes();
        let mut ctx = Context::new(light);
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(842., 660., 1.).unwrap();
        frame(&mut ctx, &mut target, &mut window);
        ctx.input.shortcuts.push(Shortcut::command('k'));
        frame(&mut ctx, &mut target, &mut window);
        ctx.input.text.push_str("zzz-nomatch");
        for _ in 0..100 {
            frame(&mut ctx, &mut target, &mut window);
            if !text(&ctx).contains("正在搜索项目文件") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let rendered = text(&ctx);
        assert!(!rendered.contains("项目文件"), "无命中不应显示项目文件分组：\n{rendered}");
        assert!(rendered.contains("没有匹配的结果"), "无命中应显示空态提示：\n{rendered}");
        assert_eq!(window.app.page, "home");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_mode_only_matches_tool_and_nav_routes() {
    use cpui::{Context, Offscreen, Shortcut};

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("doggy-command-{}-{stamp}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(">uuid.txt"), "alpha\n").unwrap();
    std::fs::write(dir.join("uuid-notes.txt"), "beta\n").unwrap();
    std::fs::write(dir.join("屏保-note.txt"), "gamma\n").unwrap();

    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    store::put(&db, "aiSettings", &serde_json::json!({ "cwd": dir.to_str().unwrap() })).unwrap();
    store::put(&db, "aiChatSessions", &serde_json::json!([{
        "title": "uuid 会话",
        "archived": false,
        "turns": [{"question": "屏保", "answer": "uuid 与屏保 的正文", "provider": "pi", "usage": "", "session": "", "error": ""}]
    }])).unwrap();
    store::put(&db, "commands", &serde_json::json!({
        "commands": [{"id": "p", "title": "uuid 运行脚本", "lines": ["echo uuid 屏保"]}]
    })).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.page = "home".into();
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let text = |ctx: &Context| {
        ctx.accessibility().nodes.iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>().join("\n")
    };
    let has_label = |ctx: &Context, label: &str| {
        ctx.accessibility().nodes.iter().any(|(_, n)| n.value() == Some(label))
    };
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str(">uuid");
    frame(&mut ctx, &mut target, &mut window);
    assert_eq!(window.app.query, ">uuid");
    let rendered = text(&ctx);
    assert!(rendered.contains("UUID 生成"), "命令模式应命中工具路由：\n{rendered}");
    assert!(
        !has_label(&ctx, "项目文件") && !rendered.contains(">uuid.txt") && !rendered.contains("uuid-notes.txt"),
        "命令模式不应搜项目文件：\n{rendered}"
    );
    assert!(!has_label(&ctx, "会话"), "命令模式不应搜会话：\n{rendered}");
    assert!(!rendered.contains("uuid 运行脚本"), "命令模式不应搜资料：\n{rendered}");
    assert!(!has_label(&ctx, "快捷入口与资料"), "命令模式不应显示资料卡片：\n{rendered}");

    // 去掉前缀后同样只匹配导航路由，不查项目文件与会话。
    ctx.input.keys.push(cpui::Key::SelectAll);
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str(">屏保");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = text(&ctx);
    assert!(rendered.contains("屏保转码"), "命令模式应命中导航路由：\n{rendered}");
    assert!(has_label(&ctx, "快捷入口"), "命令模式导航卡片应叫快捷入口：\n{rendered}");
    assert!(!has_label(&ctx, "快捷入口与资料") && !has_label(&ctx, "会话") && !has_label(&ctx, "项目文件"),
        "命令模式不应出现资料、会话或项目文件：\n{rendered}");
    assert!(!rendered.contains("屏保-note.txt"), "命令模式不应按去掉前缀后的词搜文件：\n{rendered}");
    assert!(!rendered.contains("uuid 运行脚本"), "命令模式不应命中资料库：\n{rendered}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_mode_without_suffix_lists_recent_tools_in_order() {
    use cpui::{Context, Offscreen, Shortcut};

    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.page = "home".into();
    // 依次打开 10 个工具，prefs.recent 按最近访问倒序保存，`>` 无后缀只取前 8 条。
    for key in ["uuid", "json", "base64", "hash", "time", "text", "radix", "naming", "jwt", "hmac"] {
        app.navigate(&db, key);
    }
    assert_eq!(app.prefs.recent.first().map(String::as_str), Some("hmac"));
    app.page = "home".into();
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let text = |ctx: &Context| {
        ctx.accessibility().nodes.iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>().join("\n")
    };
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str(">");
    frame(&mut ctx, &mut target, &mut window);
    assert_eq!(window.app.query, ">");
    let rendered = text(&ctx);
    let expected = [
        "HMAC 计算",
        "JWT 解析与签发",
        "命名风格转换",
        "进制转换",
        "文本处理",
        "时间戳转换",
        "Hash 摘要",
        "Base64 编解码",
    ];
    let mut at = 0;
    for title in expected {
        let found = rendered[at..]
            .find(title)
            .unwrap_or_else(|| panic!("`>` 无后缀缺少最近工具 {title}：\n{rendered}"));
        at += found + title.len();
    }
    assert!(!rendered.contains("JSON 工具") && !rendered.contains("UUID 生成"),
        "超过 8 条的更早工具不应出现：\n{rendered}");
    let has_label = |label: &str| ctx.accessibility().nodes.iter().any(|(_, n)| n.value() == Some(label));
    assert!(!has_label("项目文件") && !has_label("会话"), "`>` 无后缀只应列最近工具：\n{rendered}");
    assert!(!rendered.contains("快捷入口"), "`>` 无后缀不应显示导航或资料入口：\n{rendered}");
}

#[test]
fn multi_word_search_keeps_older_dual_term_chat_past_single_term_hits() {
    use cpui::{Context, Offscreen, Shortcut};
    let mut sessions = vec![serde_json::json!({
        "title": "旧会话双词命中",
        "archived": false,
        "turns": [{"question": "复核", "answer": "旧会话同时包含 alpha 与 beta 两个词。", "provider": "pi", "usage": "", "session": "", "error": ""}]
    })];
    for i in 1..=8 {
        sessions.push(serde_json::json!({
            "title": format!("新会话{i}"),
            "archived": false,
            "turns": [{"question": "复核", "answer": "只有 alpha 一个词。", "provider": "pi", "usage": "", "session": "", "error": ""}]
        }));
    }
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    store::put(&db, "aiChatSessions", &sessions).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.page = "home".into();
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(842., 660., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let text = |ctx: &Context| {
        ctx.accessibility().nodes.iter()
            .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
            .collect::<Vec<_>>().join("\n")
    };
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.shortcuts.push(Shortcut::command('k'));
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.text.push_str("alpha beta");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = text(&ctx);
    assert!(rendered.contains("旧会话双词命中"), "同时命中两词的旧会话被挤掉：\n{rendered}");
    assert!(
        window.app.chat_search.1.iter().any(|hit| hit.index == 0),
        "会话命中缓存缺少旧会话：\n{rendered}"
    );
    assert!(!rendered.contains("新会话"), "只命中单个词的会话不应出现：\n{rendered}");
}
