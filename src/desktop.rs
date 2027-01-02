mod appearance;
mod backdrop;
mod catalog;
mod navigation;
mod sun;
mod wallpaper;
use navigation::Space;
#[cfg(target_os = "macos")]
mod glass;
#[cfg(target_os = "macos")]
mod selection;

use crate::{ai::Ai, backup::Backup, store, toolbox::Toolbox};
use appearance::Mode;
pub(crate) use appearance::setting_section;
use cpui::{App, Bitmap, IconName as Icon, Key, KeyCode, Shortcut, Ui};
use doggy_tools::TOOLS;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

const NAV: &[(&str, &str, Icon)] = &[
    ("home", "全部工具", Icon::Home),
    ("chat", "AI 对话", Icon::Sparkle),
    ("favorites", "我的收藏", Icon::Star),
    ("recent", "最近使用", Icon::History),
    ("ledger", "记账本", Icon::Wallet),
    ("tasks", "任务管理", Icon::Calendar),
    ("audio", "音频工具", Icon::Headphones),
    ("video", "屏保转码", Icon::Film),
    ("usage", "用量统计", Icon::Sigma),
    ("commands", "命令管理", Icon::Terminal),
    ("credentials", "凭证管理", Icon::Key),
    ("prompts", "提示词模板", Icon::FileText),
    ("http", "HTTP 集合", Icon::Globe),
    ("backup", "数据中心", Icon::Database),
    ("settings", "偏好设置", Icon::Settings),
];

// 已保存的缩放下标 0 表示原始大小，显示时按百分比升序排列。
const ZOOM_PERCENT: [u8; 4] = [100, 90, 110, 120];
const ZOOM_ORDER: [usize; 4] = [1, 0, 2, 3];

// 排版模块在渲染时只拿得到 Ui 与 Theme，而 Theme 没有行距字段；界面渲染始终在主线程，
// 因此用线程本地把偏好行距传给 markdown，Desktop::themes 每次从偏好写回最新值。
// 侧栏会话行密度与助手回复跟随同理由桌面偏好下发。
thread_local! {
    static LINE_SPACING: std::cell::Cell<f32> = const { std::cell::Cell::new(DEFAULT_LINE_SPACING) };
    static SIDEBAR_DENSITY: std::cell::Cell<usize> = const { std::cell::Cell::new(SIDEBAR_DENSITY_DEFAULT) };
    static FOLLOW_MODE: std::cell::Cell<usize> = const { std::cell::Cell::new(FOLLOW_MODE_DEFAULT) };
    static SHORTCUT_OVERRIDES: std::cell::RefCell<BTreeMap<&'static str, Shortcut>> =
        std::cell::RefCell::new(BTreeMap::new());
}

// 行距偏好的基准值：保持现状的默认行距，与 1.2..=2.2 步进范围无关。
pub(crate) const DEFAULT_LINE_SPACING: f32 = 1.25;
/// 会话阅读宽度的默认值与下限（窗口放不下时按可用宽度收缩）。
pub(crate) const CHAT_WIDTH_DEFAULT: f32 = 760.;
pub(crate) const CHAT_WIDTH_MIN: f32 = 560.;
const DRAFT_UNSAVED_NOTICE: &str = "草稿未保存，请检查数据库是否可写后重试";

#[derive(Clone, Copy)]
pub(crate) struct SidebarDensity {
    pub row_height: f32,
    pub font_size: f32,
}

// 紧凑 / 标准 / 舒适三档；标准档为默认，字号是基准字号，仍随正文字号偏好偏移。
pub(crate) const SIDEBAR_DENSITIES: [SidebarDensity; 3] = [
    SidebarDensity { row_height: 28., font_size: 13. },
    SidebarDensity { row_height: 32., font_size: 13.5 },
    SidebarDensity { row_height: 36., font_size: 14. },
];
pub(crate) const SIDEBAR_DENSITY_DEFAULT: usize = 1;

// 助手回复跟随三档：智能（上翻暂停，回到底部恢复）、始终（新内容到达即贴底）、手动（仅点按钮滚动）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FollowMode { Smart, Always, Manual }
pub(crate) const FOLLOW_MODES: [FollowMode; 3] = [FollowMode::Smart, FollowMode::Always, FollowMode::Manual];
pub(crate) const FOLLOW_MODE_DEFAULT: usize = 0;

pub(crate) fn follow_mode() -> FollowMode {
    FOLLOW_MODES[FOLLOW_MODE.with(std::cell::Cell::get).min(FOLLOW_MODES.len() - 1)]
}

fn set_follow_mode(value: usize) {
    FOLLOW_MODE.with(|v| v.set(value.min(FOLLOW_MODES.len() - 1)));
}

#[cfg(test)]
pub(crate) fn set_follow_mode_for_test(value: usize) {
    set_follow_mode(value);
}

pub(crate) fn line_spacing() -> f32 {
    LINE_SPACING.with(std::cell::Cell::get)
}

fn set_line_spacing(value: f32) {
    LINE_SPACING.with(|v| v.set(value));
}

pub(crate) fn sidebar_density() -> SidebarDensity {
    SIDEBAR_DENSITY.with(|v| SIDEBAR_DENSITIES[v.get().min(SIDEBAR_DENSITIES.len() - 1)])
}

fn set_sidebar_density(value: usize) {
    SIDEBAR_DENSITY.with(|v| v.set(value.min(SIDEBAR_DENSITIES.len() - 1)));
}

// 排版测试直接切换行距，避免为离屏断言搭建整套偏好。
#[cfg(test)]
pub(crate) fn set_line_spacing_for_test(value: f32) {
    set_line_spacing(value);
}

#[cfg(test)]
pub(crate) fn set_sidebar_density_for_test(value: usize) {
    set_sidebar_density(value);
}

/// 应用级快捷键绑定项：`id` 是偏好与调用方的契约，`default` 用 CPUI `Shortcut::parse` 语法。
pub(crate) struct ShortcutBinding {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub default: &'static str,
}

pub(crate) const SHORTCUT_BINDINGS: &[ShortcutBinding] = &[
    ShortcutBinding {
        id: "global.search",
        label: "全局搜索",
        hint: "展开导航并聚焦全局搜索框。",
        default: "mod-k",
    },
    ShortcutBinding {
        id: "chat.find",
        label: "会话内查找",
        hint: "在消息、项目文件与仓库改动面板中查找。",
        default: "mod-f",
    },
    ShortcutBinding {
        id: "chat.find_replace",
        label: "查找与替换",
        hint: "在输入区打开替换行。",
        default: "mod-alt-f",
    },
    ShortcutBinding {
        id: "git.next_hunk",
        label: "下一处改动",
        hint: "仓库改动面板逐块向下步进。",
        default: "n",
    },
    ShortcutBinding {
        id: "git.previous_hunk",
        label: "上一处改动",
        hint: "仓库改动面板逐块向上步进。",
        default: "p",
    },
    ShortcutBinding {
        id: "tasks.search",
        label: "待办搜索",
        hint: "聚焦任务管理搜索框。",
        default: "mod-/",
    },
    ShortcutBinding {
        id: "tasks.page1",
        label: "待办视图：列表",
        hint: "切换到列表视图。",
        default: "mod-1",
    },
    ShortcutBinding {
        id: "tasks.page2",
        label: "待办视图：看板",
        hint: "切换到看板视图。",
        default: "mod-2",
    },
    ShortcutBinding {
        id: "tasks.page3",
        label: "待办视图：日历",
        hint: "切换到日历视图。",
        default: "mod-3",
    },
    ShortcutBinding {
        id: "tasks.page4",
        label: "待办视图：四象限",
        hint: "切换到四象限视图。",
        default: "mod-4",
    },
    ShortcutBinding {
        id: "tasks.today",
        label: "待办今日",
        hint: "切换到今日待办。",
        default: "mod-b",
    },
    ShortcutBinding {
        id: "tasks.new",
        label: "新建待办",
        hint: "打开新建待办编辑框。",
        default: "mod-n",
    },
];

impl ShortcutBinding {
    pub(crate) fn default_shortcut(&self) -> Shortcut {
        // 表内默认串均为有效写法，解析失败时回退到原默认 command-k。
        Shortcut::parse(self.default).unwrap_or_else(|| Shortcut::command('k'))
    }
}

// 普通编辑键、Enter/Esc 与 CPUI 内建编辑组合不参与重绑；字符键还必须带命令/控制/Alt 修饰，避免与文本输入冲突。
fn is_bindable_shortcut(shortcut: Shortcut) -> bool {
    let modifier = shortcut.mods.cmd || shortcut.mods.ctrl || shortcut.mods.alt;
    match shortcut.key {
        KeyCode::Char(c) => {
            modifier
                && !c.is_whitespace()
                && !matches!(c.to_ascii_lowercase(), 'a' | 'c' | 'v' | 'x' | 'y' | 'z')
        }
        KeyCode::Named(
            Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12,
        ) => true,
        KeyCode::Named(_) => false,
    }
}

fn parse_shortcut_text(text: &str) -> Option<Shortcut> {
    let shortcut = Shortcut::parse(text)?;
    is_bindable_shortcut(shortcut).then_some(shortcut)
}

fn set_shortcuts(saved: &BTreeMap<String, String>) {
    SHORTCUT_OVERRIDES.with(|overrides| {
        let mut overrides = overrides.borrow_mut();
        overrides.clear();
        for binding in SHORTCUT_BINDINGS {
            if let Some(shortcut) = saved
                .get(binding.id)
                .and_then(|text| parse_shortcut_text(text))
            {
                overrides.insert(binding.id, shortcut);
            }
        }
    });
}

/// 读取某个应用级快捷键：优先用户保存的有效组合，缺失或非法时回退该平台默认。
pub(crate) fn configured_shortcut(id: &str) -> cpui::Shortcut {
    if let Some(shortcut) = SHORTCUT_OVERRIDES.with(|overrides| overrides.borrow().get(id).copied())
    {
        return shortcut;
    }
    SHORTCUT_BINDINGS
        .iter()
        .find(|binding| binding.id == id)
        .map(ShortcutBinding::default_shortcut)
        // 未知 ID 不中断界面，回退到原全局搜索默认。
        .unwrap_or_else(|| Shortcut::command('k'))
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    favorites: Vec<String>,
    recent: Vec<String>,
    counts: BTreeMap<String, u64>,
    theme: usize,
    zoom: usize,
    mode: Option<Mode>,
    glass: bool,
    glass_transparency: Option<u8>,
    font: String,
    mono_font: String,
    font_size: u8,
    line_spacing: f32,
    sidebar_density: usize,
    follow_mode: usize,
    chat_width: f32,
    reduce_motion: bool,
    hide_pet: bool,
    pet_position: Option<(f32, f32)>,
    wallpaper_strength: Option<u8>,
    wallpaper_blur: Option<u8>,
    shortcuts: BTreeMap<String, String>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            favorites: Vec::new(),
            recent: Vec::new(),
            counts: BTreeMap::new(),
            theme: 0,
            zoom: 0,
            mode: None,
            glass: false,
            glass_transparency: None,
            font: String::new(),
            mono_font: String::new(),
            font_size: Preferences::DEFAULT_FONT_SIZE,
            line_spacing: DEFAULT_LINE_SPACING,
            sidebar_density: SIDEBAR_DENSITY_DEFAULT,
            follow_mode: FOLLOW_MODE_DEFAULT,
            chat_width: CHAT_WIDTH_DEFAULT,
            reduce_motion: false,
            hide_pet: false,
            pet_position: None,
            wallpaper_strength: None,
            wallpaper_blur: None,
            shortcuts: BTreeMap::new(),
        }
    }
}
impl Preferences {
    fn visit(&mut self, key: &str) {
        self.recent.retain(|x| x != key);
        self.recent.insert(0, key.into());
        self.recent.truncate(20);
        let count = self.counts.entry(key.into()).or_default();
        *count = count.saturating_add(1);
    }
}

pub struct Window {
    db: Connection,
    app: Desktop,
    #[cfg(target_os = "macos")]
    glass: glass::Glass,
    #[cfg(target_os = "macos")]
    hotkey: Option<selection::Hotkey>,
}
impl Window {
    pub fn new(db: Connection, app: Desktop) -> Self {
        Self {
            db, app,
            #[cfg(target_os = "macos")]
            glass: glass::Glass::default(),
            #[cfg(target_os = "macos")]
            hotkey: None,
        }
    }
}

pub struct Desktop {
    prefs: Preferences,
    brand: Bitmap,
    pet: appearance::PetImage,
    wallpaper: wallpaper::Wallpaper,
    wallpaper_preview: Option<(u8, u8)>,
    page: String,
    space: Space,
    query: String,
    ai_settings: bool,
    glass_preview: Option<u8>,
    folded_nav: bool,
    chat_nav_open: bool,
    diag_copied: bool,
    // 全局搜索结果按查询词缓存，避免每帧重扫全部会话正文。
    chat_search: (String, Vec<crate::ai::ChatHit>),
    shortcut_search: String,
    shortcut_capture: Option<&'static str>,
    ledger: crate::ledger::Ledger,
    tasks: crate::tasks::Tasks,
    toolbox: Toolbox,
    ai: Ai,
    backup: Backup,
    file: PathBuf,
    notice: String,
}
impl Desktop {
    pub fn load(db: &Connection, file: PathBuf) -> Result<Self, String> {
        let mut prefs: Preferences = store::get(db, "desktop")?;
        prefs.normalize();
        set_shortcuts(&prefs.shortcuts);
        // 旧数据缺少字段时由默认值补齐；异常值夹回下限。
        prefs.chat_width = if prefs.chat_width.is_finite() {
            prefs.chat_width.max(CHAT_WIDTH_MIN)
        } else {
            CHAT_WIDTH_DEFAULT
        };
        let mut notice = String::new();
        let pet = appearance::PetImage::load(db).unwrap_or_else(|e| {
            notice = format!("桌宠图片读取失败，已显示默认水豚：{e}");
            Default::default()
        });
        let wallpaper = wallpaper::Wallpaper::load(db).unwrap_or_else(|e| {
            notice = if notice.is_empty() {
                format!("壁纸图片读取失败，已恢复内置背景：{e}")
            } else {
                format!("{notice}；壁纸图片读取失败，已恢复内置背景：{e}")
            };
            Default::default()
        });
        Ok(Self {
            prefs,
            pet,
            wallpaper,
            wallpaper_preview: None,
            brand: Bitmap::from_png(include_bytes!("../assets/brand.png")).map_err(|e| e.to_string())?,
            // 主要用途是 AI 对话，启动直接进对话页。
            page: "chat".into(),
            space: Space::Tools,
            query: String::new(),
            ai_settings: false,
            glass_preview: None,
            folded_nav: false,
            chat_nav_open: false,
            diag_copied: false,
            chat_search: (String::new(), Vec::new()),
            shortcut_search: String::new(),
            shortcut_capture: None,
            ledger: crate::ledger::Ledger::load(db)?,
            tasks: crate::tasks::Tasks::load(db)?,
            toolbox: Toolbox::load(db)?,
            ai: Ai::load(db)?,
            backup: Backup::default(),
            file,
            notice,
        })
    }
    pub fn zoom(&self) -> f32 {
        f32::from(ZOOM_PERCENT[self.prefs.zoom]) / 100.
    }
    fn save(&mut self, db: &Connection) -> bool {
        let result = store::put(db, "desktop", &self.prefs);
        let saved = result.is_ok();
        self.notice = result.err().unwrap_or_default();
        saved
    }
    fn navigate(&mut self, db: &Connection, page: &str) {
        self.notice.clear();
        if TOOLS.iter().any(|t| t.0 == page) {
            // 搜索可以从工具详情发起；返回搜索时不能再次计入访问，也不把搜索词写进偏好。
            let source = if matches!(self.page.as_str(), "favorites" | "recent" | "home") {
                self.page.clone()
            } else { "home".into() };
            self.toolbox.origin = Some((source, std::mem::take(&mut self.query)));
            self.prefs.visit(page);
            self.save(db);
        } else {
            self.toolbox.origin = None;
            self.query.clear();
            if page == "home" { self.toolbox.category = ""; }
        }
        if page != "settings" {
            self.diag_copied = false;
            self.shortcut_capture = None;
        }
        self.space = self.space.for_page(page);
        self.page = page.into();
    }

    // 只读白名单摘要：报版本、平台、Agent 是否存在、模型档位、桥接与最近失败有无，
    // 不输出错误原文，不读 auth 文件、不输出系统提示词、工作目录或环境变量。
    fn diagnostic_summary(&self, db: &Connection) -> String {
        const PROVIDERS: [&str; 3] = ["pi", "codex", "claude"];
        let settings: serde_json::Value = store::get(db, "aiSettings").unwrap_or_default();
        let provider = settings.get("provider").and_then(|v| v.as_str())
            .filter(|p| PROVIDERS.contains(p)).unwrap_or("pi");
        let agent = match provider { "pi" => "Pi", "codex" => "Codex", "claude" => "Claude Code", _ => provider };
        let index = PROVIDERS.iter().position(|p| *p == provider).unwrap_or(0);
        let model = settings.get("models").and_then(|v| v.get(index)).and_then(|v| v.as_str())
            .map(str::trim).filter(|m| !m.is_empty()).unwrap_or("本机默认");
        let chats: serde_json::Value = store::get(db, "aiChatSessions").unwrap_or_default();
        let chats = chats.as_array().map(Vec::as_slice).unwrap_or(&[]);
        let mut effort = String::new();
        for chat in chats.iter().rev() {
            effort = chat.get("session").and_then(|s| s.get("effort")).and_then(|v| v.as_str())
                .map(str::trim).unwrap_or("").to_owned();
            if effort.is_empty() {
                let turns = chat.get("turns").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or(&[]);
                for turn in turns.iter().rev() {
                    if let Some(value) = turn.get("effort").and_then(|v| v.as_str())
                        .map(str::trim).filter(|e| !e.is_empty())
                    {
                        effort = value.to_owned();
                        break;
                    }
                }
            }
            if !effort.is_empty() { break; }
        }
        let mut has_failure = false;
        'failure: for chat in chats.iter().rev() {
            let turns = chat.get("turns").and_then(|v| v.as_array()).map(Vec::as_slice).unwrap_or(&[]);
            for turn in turns.iter().rev() {
                if turn.get("error").and_then(|v| v.as_str()).is_some_and(|e| !e.trim().is_empty()) {
                    has_failure = true;
                    break 'failure;
                }
            }
        }
        let command = if local_command_exists(provider) { "已找到" } else { "未找到" };
        let bridge = if bridge_script_exists() { "存在" } else { "缺失" };
        format!(
            "工具箱版本：{}\n平台：{} {}\n当前 Agent：{agent}（本机命令{command}）\n当前模型：{model}\n思考档位：{}\n桥接脚本：{bridge}\n最近失败：{}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if effort.is_empty() { "默认" } else { effort.as_str() },
            if has_failure { "有" } else { "无" },
        )
    }

    fn diagnostic_section(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        setting_section(ui, "诊断摘要", "只复制版本、平台、Agent、模型与最近失败有无，不含错误原文、密钥或环境变量。", |ui| {
            ui.row().w_fill().items_center().gap(10).flex_wrap().children(|ui| {
                let copied = self.diag_copied;
                if ui.button("复制诊断摘要")
                    .icon(if copied { Icon::Check } else { Icon::Copy })
                    .outline()
                    .aria_label("复制诊断摘要")
                    .clicked()
                {
                    // 会话 JSON 较大，实际点击时再读库生成，避免设置页每帧解码整份会话。
                    let summary = self.diagnostic_summary(db);
                    ui.copy_text(&summary);
                    self.diag_copied = true;
                    ui.toast("已复制诊断摘要").success();
                }
                if copied {
                    let success = ui.theme().success;
                    ui.text("已复制").text_sm().text_color(success);
                } else {
                    ui.text("只读收集，不写配置、不发请求。").text_sm().muted();
                }
            });
        });
    }
    fn back(&mut self) {
        if let Some((page, query)) = self.toolbox.origin.take() {
            self.page = page;
            self.query = query;
            self.notice.clear();
        } else if self.page == "settings" && self.ai_settings {
            // AI 设置是对话页的子页，鼠标后退键也按原路返回对话。
            self.page = "chat".into();
            self.notice.clear();
        }
    }
    fn sidebar(&mut self, ui: &mut Ui<'_>, db: &Connection) -> f32 {
        let t = ui.theme();
        let rail = appearance::sidebar_bg(t);
        // 红绿灯由系统定位。全屏与离屏模式下预留值为零。
        let bar = ui.title_bar_insets();
        let compact = ui.window_size().0 < 990.;
        // 对话已有项目栏，单独记住主导航的展开状态，不影响其他页面。
        let chat = self.page == "chat";
        let search_key = self.shortcut_capture.is_none()
            && ui.shortcut_pressed(crate::desktop::configured_shortcut("global.search"));
        let folded = if chat { !self.chat_nav_open } else { self.folded_nav };
        if folded && self.query.is_empty() && !search_key {
            ui.column().w(bar.left.max(64.)).h_fill().bg(rail)
                .pt(bar.height + 12.).pb(12).gap(10).items_center().children(|ui| {
                    if ui.button("展开导航").icon(Icon::Sidebar).icon_only().ghost().tooltip("展开导航").clicked() {
                        if chat { self.chat_nav_open = true; } else { self.folded_nav = false; }
                    }
                    ui.scroll().fill().gap(6).items_center().children(|ui| self.compact_nav(ui, db));
                    self.zoom_button(ui, db);
                    self.mode_button(ui, db);
                });
            return bar.left.max(64.);
        }
        if search_key && folded {
            if chat { self.chat_nav_open = true; } else { self.folded_nav = false; }
        }
        let width = if compact { 182. } else { 220. };
        // 窄窗侧栏垂直空间有限，收紧项间距，保证主菜单首屏不被底部公共入口遮挡，其余仍可滚动访问。
        let gap = if compact { 4. } else { 10. };
        ui.column().w(width).h_fill()
            .bg(rail)
            .px(12).pb(12).gap(gap).children(|ui| {
                ui.row().w_fill().pt(bar.height + 10.).px(4).gap(8).items_center().drag_window().children(|ui| {
                    if self.space == Space::Tools {
                        ui.image(self.prefs.sidebar_image(&self.brand)).size(32, 32);
                    } else {
                        ui.row().w(32).h(32).rounded(9).bg(t.accent).items_center().justify_center().children(|ui| {
                            ui.icon(if self.space == Space::Ledger { Icon::Wallet } else { Icon::Checklist })
                                .size(20).text_color(t.accent_foreground);
                        });
                    }
                    ui.text(self.space.title()).font_semibold().text_size(if compact { 15 } else { 17 }).w_fill();
                    if ui.button("收起导航").icon(Icon::SidebarCollapsed).icon_only().small().ghost().tooltip("收起导航").clicked() {
                        if chat { self.chat_nav_open = false; } else { self.folded_nav = true; }
                    }
                });
                self.space_switch(ui, db);
                ui.row().w_fill().gap(4).px(10).h(38).rounded(10).bg(appearance::frosted_surface(t)).border(1, appearance::frosted_border(t))
                    .focus_within(|s| s.ring(3, t.ring)).items_center().children(|ui| {
                    let search = ui.text_input(&mut self.query).w_fill().unframed().icon(Icon::Search)
                        .aria_label("全局搜索").placeholder("搜索工具和资料").response();
                    if search_key { ui.focus(&search); }
                    // 清空按钮与快捷键提示共用一行，输入时下方导航不跳动。
                    if self.query.is_empty() {
                        ui.text(if cfg!(target_os = "macos") { "⌘K" } else { "Ctrl K" }).text_size(12).muted();
                    } else if ui.button("退出搜索").icon(Icon::Close).icon_only().ghost().small()
                        .tooltip("退出搜索 · Esc").clicked() || ui.key_pressed(Key::Escape) {
                        self.query.clear();
                    }
                });
                let mut nav = t;
                nav.muted = t.surface.mix(t.accent, if t.is_dark() { 0.26 } else { 0.16 });
                ui.with_theme(nav, |ui| self.space_menu(ui, db));
                ui.separator();
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    let status = self.ai.assistant.status();
                    ui.icon(if status.is_some() { Icon::Sparkle } else { Icon::HardDrive }).size(15).text_color(t.muted_foreground);
                    ui.text(status.unwrap_or("本地工作区")).text_sm().muted().truncate().w_fill();
                    self.zoom_button(ui, db);
                    self.mode_button(ui, db);
                });
            });
        width
    }
    fn zoom_button(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let current = self.prefs.zoom;
        let trigger = ui.button(format!("{}%", ZOOM_PERCENT[current])).small().ghost()
            .aria_label("整体缩放").tooltip("整体缩放").response();
        ui.dropdown_menu(&trigger).side(cpui::Side::Top).children(|ui| {
            for i in ZOOM_ORDER {
                // CPUI 的 checked 是可多选开关，选完不关菜单。缩放是单选命令。
                let item = ui.menu_item(format!("{}%", ZOOM_PERCENT[i]));
                let item = if i == current { item.icon(Icon::Check) } else { item };
                if item.clicked() && i != current {
                    self.prefs.zoom = i;
                    if self.save(db) {
                        ui.set_zoom(self.zoom());
                    } else {
                        self.prefs.zoom = current;
                    }
                }
            }
        });
    }
    fn mode_button(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let (icon, title, mode) = if ui.theme().is_dark() {
            (Icon::Sun, "切换到浅色", Mode::Light)
        } else {
            (Icon::Moon, "切换到深色", Mode::Dark)
        };
        if ui.button(title).icon(icon).icon_only().ghost().tooltip(title).clicked() {
            let previous = self.prefs.mode;
            self.prefs.mode = Some(mode);
            if self.save(db) { self.apply(ui); } else { self.prefs.mode = previous; }
        }
    }
    fn header(&mut self, ui: &mut Ui<'_>, db: &Connection, page: &str) {
        if page == "home" && self.prefs.home_wallpaper(ui, self.toolbox.category) {
            return;
        }
        ui.row().w_fill().gap(10).items_center().children(|ui| {
            let tool = TOOLS.iter().find(|t| t.0 == page);
            if let Some(&(_, _, group)) = tool {
                let source = self.toolbox.origin.as_ref().map(|(p,q)| if q.trim().is_empty() { label(p) } else { "搜索结果" }).unwrap_or("全部工具");
                if ui.button(source).icon(Icon::ArrowLeft).ghost().clicked() { self.back(); }
                ui.icon(Icon::ChevronRight).size(14);
                ui.text(group).muted().text_sm().truncate().w_fill();
            } else if page == "home" {
                let compact = ui.window_size().0 < 990.;
                ui.text(label(page)).font_semibold().text_size(if compact { 24 } else { 28 });
                ui.spacer();
                let count = TOOLS.iter().filter(|t| self.toolbox.category.is_empty() || t.2 == self.toolbox.category).count();
                ui.text(format!("{count} 个工具")).muted().text_sm();
                if ui.button("AI 对话").icon(Icon::Sparkle).primary().clicked() {
                    self.navigate(db, "chat");
                }
            } else if page == "usage" {
                ui.title(label(page));
                self.ai.usage_header(ui);
            } else if page == "settings" && self.ai_settings {
                // AI 设置由对话页齿轮进入，页头提供固定可见的返回入口，窄窗与滚动时也能点到。
                if ui.button("返回对话").icon(Icon::ArrowLeft).outline().clicked() {
                    self.back();
                }
                ui.title(label(page));
                ui.spacer();
            } else {
                ui.title(label(page));
                ui.spacer();
            }
            if tool.is_some() {
                let list = &mut self.prefs.favorites;
                let saved = list.iter().any(|v| v == page);
                if ui.button(if saved { "取消收藏" } else { "收藏" }).icon(Icon::Star).ghost().clicked() {
                    if saved { list.retain(|v| v != page); } else { list.push(page.into()); }
                    self.save(db);
                }
            }
            let module = if tool.is_some() { "tools" } else { page };
            if Toolbox::can_review(page)
                && self.ai.assistant.allowed(module)
                && ui.button("AI 复核").icon(Icon::Sparkle).outline().clicked() {
                let draft = self.toolbox.review(page);
                match draft.ok_or_else(|| "暂无可复核内容，敏感工具不提供复核。".to_owned()).and_then(|v| self.ai.assistant.review(v)) {
                    Ok(()) => self.navigate(db, "chat"),
                    Err(e) => self.notice = e,
                }
            }
        });
    }
}
// 与 src/ai/runtime.rs 的 search_dirs 保持一致：Finder 启动时补齐常见安装位置，含 nvm 各版本。
fn local_command_exists(name: &str) -> bool {
    fn executable(path: &std::path::Path) -> bool {
        let Ok(meta) = std::fs::metadata(path) else { return false };
        if !meta.is_file() { return false; }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        { true }
    }
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.is_absolute() {
                dirs.push(dir);
            } else if let Ok(cwd) = std::env::current_dir() {
                dirs.push(cwd.join(dir));
            }
        }
    }
    let mut extra: Vec<std::path::PathBuf> = [
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "/opt/local/bin",
        "/usr/bin",
        "/bin",
    ]
    .into_iter()
    .map(std::path::PathBuf::from)
    .collect();
    if let Some(home) = dirs::home_dir() {
        extra.push(home.join(".local/bin"));
        extra.push(home.join(".volta/bin"));
        extra.push(home.join(".asdf/shims"));
        extra.push(home.join(".fnm/current/bin"));
        extra.push(home.join(".nvm/current/bin"));
        if let Ok(versions) = std::fs::read_dir(home.join(".nvm/versions/node")) {
            let mut versions: Vec<_> = versions
                .filter_map(|entry| entry.ok().map(|e| e.path()))
                .collect();
            versions.sort();
            for version in versions.into_iter().rev() {
                extra.push(version.join("bin"));
            }
        }
    }
    for dir in extra {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs.iter().any(|dir| executable(&dir.join(name)))
}

// 与 src/ai/runtime.rs 的 bridge_script_path 保持一致：开发态取源码 sdk/，打包态取 .app 资源目录。
fn bridge_script_exists() -> bool {
    let path = std::env::current_exe().ok().and_then(|exe| {
        let parent = exe.parent()?.to_path_buf();
        parent.ends_with("Contents/MacOS")
            .then(|| parent.with_file_name("Resources").join("sdk/bridge.mjs"))
    }).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("sdk/bridge.mjs"));
    path.is_file()
}

/// 按业务操作分区，前景面板浮于固定背景之上，用独立圆角、轻边框与柔和阴影建立清晰层次。
pub(crate) fn panel<'u, 'a>(ui: &'u mut Ui<'a>) -> cpui::Container<'u, 'a> {
    let t = ui.theme();
    ui.column()
        .w_fill()
        .bg(appearance::frosted_surface(t))
        .rounded(t.radius_lg)
        .border(1, appearance::frosted_border(t))
        .shadow(14, 3, appearance::frosted_shadow(t))
        .p(14)
        .gap(10)
}

fn label(page: &str) -> &'static str {
    NAV.iter().find(|x| x.0 == page).map(|x| x.1).unwrap_or("搜索结果")
}
impl App for Window {
    fn close_requested(&mut self, window: cpui::Window) -> bool {
        if window != cpui::Window::MAIN {
            return true;
        }
        // 主窗关闭前补写草稿；失败重试并在窗口显示提示，拒绝关闭以保住草稿。
        if self.app.ai.assistant.flush_draft_backup(&self.db, true) {
            return true;
        }
        self.app.notice = DRAFT_UNSAVED_NOTICE.into();
        false
    }
    #[cfg(target_os = "macos")]
    fn update(&mut self, control: &mut cpui::AppControl<'_>) {
        // 取词完成后再激活工具台，否则系统焦点已经离开原应用。
        if let Some(text) = self.hotkey.as_ref().and_then(selection::Hotkey::receive) {
            if self.app.page != "translate" || !self.app.query.is_empty() {
                self.app.navigate(&self.db, "translate");
            }
            self.app.toolbox.translate_selection(text, control.waker());
            control.focus_window(cpui::Window::MAIN);
        }
    }
    fn paint(&mut self, tag: u32, frame: &mut cpui::Frame<'_>, rect: cpui::Rect) {
        self.app.ai.paint(tag, frame, rect);
    }
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let db = &self.db;
        let app = &mut self.app;
        app.ai.assistant.tick(ui, db);
        app.pet.tick(ui, db, &mut app.notice);
        app.wallpaper.tick(ui, db, &mut app.notice);
        let http_busy = app.toolbox.tick(db);
        let mut restored = None;
        #[cfg(target_os = "macos")]
        let glass = self.glass.update(ui, app.prefs.glass);
        #[cfg(not(target_os = "macos"))]
        let glass = false;
        let sky = (app.prefs.mode == Some(Mode::Time)).then(sun::Sky::now);
        if let Some(sky) = sky && sky.dark != ui.theme().is_dark() { app.apply(ui); }
        let mut t = ui.theme();
        if let Some(sky) = sky { t = sky.tint(ui, t); }
        let padding = if ui.window_size().0 < 990. { 14 } else { 24 };
        // 仅改变底色覆盖率，不降低整个窗口的不透明度，否则文字也会变淡。
        if glass {
            let strength = app.glass_preview.unwrap_or_else(|| app.prefs.transparency());
            t.background.a = 1. - f32::from(strength) / 100.;
        }
        // 深色磨砂保留一层中性底，避免浅色窗后内容把背景照得比卡片还亮。
        let base = if glass && t.is_dark() {
            t.background.alpha(0.55 + 0.45 * t.background.a)
        } else { t.background };
        // 自定义壁纸强度与模糊在当前帧开始前取定，拖动中只影响绘制，不重建主题。
        let (wallpaper_strength, wallpaper_blur) = app.wallpaper_preview
            .unwrap_or((app.prefs.wallpaper_strength(), app.prefs.wallpaper_blur()));
        let (window_width, window_height) = ui.window_size();
        // 背景整窗只绘制一次：壁纸与内置插画共用窗口坐标，侧栏在其上叠半透明磨砂。
        let backdrop_chat = app.query.trim().is_empty() && app.page == "chat";
        ui.with_theme(t, |ui| ui.row().fill().gap(0).bg(base).children(|ui| {
            // 强度为零时完全跳过背景生成，避免为不可见的插画或壁纸做模糊。
            if wallpaper_strength > 0 {
                let wallpaper = app.wallpaper.bitmap(wallpaper_blur);
                backdrop::paint(ui, app.prefs.theme, glass, backdrop_chat, sky, backdrop::Backdrop {
                    custom: wallpaper.as_ref(),
                    strength: wallpaper_strength,
                    blur: wallpaper_blur,
                    viewport: (window_width.max(1.), window_height.max(1.)),
                });
            }
            // 鼠标后退键先关闭搜索层，再按原路返回，不重复记入最近使用。
            if ui.back_pressed() {
                if app.query.is_empty() { app.back(); } else { app.query.clear(); }
            }
            let rail_width = app.sidebar(ui, db);
            ui.column().w(1).h_fill().bg(appearance::sidebar_divider(t)).children(|_| {});
            let page = if app.query.trim().is_empty() { app.page.clone() } else { "search".into() };
            // 在侧栏处理完导航后的最终页面上判断离页，Dashboard::leave 内部已防重复分配。
            if page != "usage" { app.ai.leave_usage(); }
            if page != "search" && !app.chat_search.0.is_empty() { app.leave_search(ui); }
            // 离开对话页（含搜索）时立即写一次待落库草稿；失败提示放到桌面级，切页后仍可见。
            if page != "chat" && !app.ai.assistant.flush_draft_backup(db, false) {
                app.notice = DRAFT_UNSAVED_NOTICE.into();
            }
            let is_chat = page == "chat";
            // 主内容视口：底层固定氛围画布已在整窗后方绘制，前景滚动面板独立移动且不带走背景。
            ui.column().fill().overflow_hidden().children(|ui| {
                if is_chat {
                    // 会话栏和消息各自滚动，输入区固定在底部；宿主只分配剩余视口。
                    ui.key("chat", |ui| {
                        ui.column().fill().children(|ui| {
                            if !app.notice.is_empty() { ui.alert(&app.notice).warning(); }
                            app.ai.assistant.set_reading_width(app.prefs.chat_width);
                            if app.ai.assistant.ui(ui, db) {
                                app.ai_settings = true;
                                app.navigate(db, "settings");
                            }
                            if let Some(width) = app.ai.assistant.take_reading_width_change() {
                                let previous = app.prefs.chat_width;
                                app.prefs.chat_width = width.max(CHAT_WIDTH_MIN);
                                if !app.save(db) {
                                    app.prefs.chat_width = previous;
                                }
                            }
                        });
                    });
                    return;
                }
                let bottom = if page == "home" { (ui.window_size().1 * 0.098).clamp(40., 92.) } else { 16. };
                ui.column().fill().px(padding).pb(bottom).gap(14).children(|ui| {
                    ui.column().w_fill().pt(18).drag_window().children(|ui| app.header(ui, db, &page));
                    if !app.notice.is_empty() { ui.alert(&app.notice).warning(); }
                    if page == "home" { app.categories(ui); }
                    ui.key((&page, app.toolbox.category, app.ai_settings), |ui| {
                        ui.scroll().fill().gap(14).px(4).pt(3).pb(24).scrollbar_gutter().children(|ui| match page.as_str() {
                            "home" | "recent" | "favorites" | "search" => app.catalog(ui, db),
                            "ledger" => app.ledger.ui(ui, db, app.folded_nav),
                            "tasks" => app.tasks.ui(ui, db, app.folded_nav),
                            "usage" => app.ai.usage_ui(ui),
                            "settings" => app.settings(ui, db),
                            "backup" => restored = app.backup.ui(ui, db, &app.file, http_busy || app.ai.assistant.busy()),
                            #[cfg(target_os = "macos")]
                            "translate" => {
                                let mut enabled = self.hotkey.is_some();
                                appearance::setting_switch(ui, "⌥D 全局划词翻译", "仅本次运行有效，按快捷键会将选中文字发送给下方服务。", &mut enabled);
                                if enabled != self.hotkey.is_some() {
                                    app.notice.clear();
                                    self.hotkey = if enabled {
                                        selection::Hotkey::register(ui.waker()).map_err(|e| app.notice = e).ok()
                                    } else { None };
                                }
                                app.toolbox.ui(ui, &page, db);
                            }
                            _ => app.toolbox.ui(ui, &page, db),
                        })
                    });
                });
            });
            if !app.prefs.hide_pet {
                let previous = app.prefs.pet_position;
                ui.key("companion", |ui| backdrop::companion(ui, rail_width, app.ai.assistant.busy(), &mut app.prefs.pet_position, app.pet.image.as_ref()));
                if previous != app.prefs.pet_position && !app.save(db) {
                    app.prefs.pet_position = previous;
                }
            }
        }));
        if let Some(next) = restored {
            next.apply(ui);
            #[cfg(target_os = "macos")]
            { self.hotkey = None; }
            self.app = next;
        }
    }
}

#[cfg(test)]
#[test]
fn usage_route_stays_in_current_workspace() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "usage");
    assert_eq!(app.page, "usage");
    assert!(app.space == Space::Tools);
    assert!(app.toolbox.origin.is_none());
}

#[cfg(test)]
#[test]
fn ai_settings_back_returns_to_chat_on_narrow_window() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionData, ActionRequest, Node, Role, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    store::put(&db, "aiSettings", &serde_json::json!({"system": "初始提示"})).unwrap();
    store::put(&db, "aiChatSessions", &serde_json::json!([{
        "title": "原会话", "archived": false,
        "turns": [{"question": "原问题", "answer": "原回答", "provider": "pi", "usage": "", "session": "", "error": ""}]
    }])).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    let (mut theme, _) = app.themes();
    theme.motion = 0.;
    app.navigate(&db, "chat");
    let mut window = Window::new(db, app);
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(842., 550., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let text = |ctx: &Context| ctx.accessibility().nodes.iter()
        .filter_map(|(_, n)| n.value().or_else(|| n.label())).collect::<Vec<_>>().join("\n");
    let click = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, label: &str| {
        let (id, node) = ctx.accessibility().nodes.into_iter().find(|(_, n)| {
            (n.label() == Some(label) || n.value() == Some(label) || n.description() == Some(label))
                && n.supports_action(Action::Click)
        }).unwrap_or_else(|| panic!("缺少可点击项 {label}：\n{}", text(ctx)));
        let rect = node.bounds().unwrap_or_else(|| panic!("{label} 缺少布局边界"));
        assert!(rect.x0 >= 0. && rect.y0 >= 0. && rect.x1 <= 842. && rect.y1 <= 550., "窄窗下 {label} 越界：{rect:?}");
        assert!(rect.x1 - rect.x0 > 20. && rect.y1 - rect.y0 > 10., "窄窗下 {label} 不可见：{rect:?}");
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        frame(ctx, target, window);
    };
    let set = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window,
               select: &dyn Fn(&Node) -> bool, value: &str| {
        let id = ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.supports_action(Action::SetValue) && select(n))
            .unwrap_or_else(|| panic!("缺少输入框：\n{}", text(ctx))).0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::SetValue, target_tree: TreeId::ROOT, target_node: id,
            data: Some(ActionData::Value(value.into())),
        }));
        frame(ctx, target, window);
    };
    let type_editor = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, value: &str| {
        let id = ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == Role::MultilineTextInput)
            .unwrap_or_else(|| panic!("缺少输入区：\n{}", text(ctx))).0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Focus, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        frame(ctx, target, window);
        ctx.input.text.push_str(value);
        frame(ctx, target, window);
    };
    frame(&mut ctx, &mut target, &mut window);
    click(&mut ctx, &mut target, &mut window, "原会话");
    assert!(text(&ctx).contains("原问题") && text(&ctx).contains("原回答"));
    type_editor(&mut ctx, &mut target, &mut window, "未发送草稿");
    assert!(text(&ctx).contains("未发送草稿"));

    click(&mut ctx, &mut target, &mut window, "AI 设置");
    assert_eq!(window.app.page, "settings");
    assert!(window.app.ai_settings && text(&ctx).contains("保存 AI 设置"));
    set(&mut ctx, &mut target, &mut window, &|n| n.label() == Some("系统提示"), "未保存提示");
    click(&mut ctx, &mut target, &mut window, "返回对话");
    assert_eq!(window.app.page, "chat");
    assert!(text(&ctx).contains("原问题") && text(&ctx).contains("原回答") && text(&ctx).contains("未发送草稿"));
    let saved: serde_json::Value = store::get(&window.db, "aiSettings").unwrap();
    assert_eq!(saved["system"], "初始提示", "返回对话不得自动保存 AI 设置");

    // 鼠标后退键与按钮共用同一返回逻辑。
    click(&mut ctx, &mut target, &mut window, "AI 设置");
    ctx.input.back = true;
    frame(&mut ctx, &mut target, &mut window);
    ctx.input.back = false;
    assert_eq!(window.app.page, "chat");
    assert_eq!(store::get::<serde_json::Value>(&window.db, "aiSettings").unwrap()["system"], "初始提示");
}

#[cfg(test)]
#[test]
fn diagnostic_summary_copies_whitelist_without_secrets() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, Role, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    store::put(&db, "aiSettings", &serde_json::json!({
        "provider": "claude",
        "models": ["pi-default-model", "secret-other-model", "claude-sonnet-4"],
        "system": "SECRET-SYSTEM-PROMPT",
        "cwd": "/Users/private/secret-workspace",
        "token": "sk-secret-token-123456",
        "apiKey": "sk-secret-api-key-654321",
        "disabled": []
    })).unwrap();
    store::put(&db, "aiChatSessions", &serde_json::json!([{
        "title": "排障会话",
        "archived": false,
        "session": {"provider": "claude", "model": "claude-sonnet-4", "effort": "high", "cwd": "/Users/private/secret-workspace"},
        "turns": [{
            "question": "问题", "answer": "回答", "provider": "claude", "usage": "", "session": "",
            "error": "读取 /Users/private/error-workspace/config.json 失败：凭证 sk-error-secret-9f3a2b 已过期\n第二行 SECRET-ERROR-LINE", "effort": "low"
        }]
    }])).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.ai_settings = true;
    app.navigate(&db, "settings");
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(1220., 1600., 1.).unwrap();
    ctx.frame(&mut target, &mut window);
    ctx.frame(&mut target, &mut window);
    let all_text = |ctx: &Context| ctx.accessibility().nodes.iter()
        .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
        .collect::<Vec<_>>().join("\n");
    let (id, node) = ctx.accessibility().nodes.into_iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some("复制诊断摘要"))
        .unwrap_or_else(|| panic!("缺少复制诊断摘要按钮：\n{}", all_text(&ctx)));
    let rect = node.bounds().unwrap_or_else(|| panic!("复制诊断摘要按钮缺少边界"));
    assert!(rect.x0 >= 0. && rect.y0 >= 0. && rect.x1 <= 1220. && rect.y1 <= 1600., "按钮越界：{rect:?}");
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
    }));
    let output = ctx.frame(&mut target, &mut window);
    let summary = output.clipboard.expect("点击复制诊断摘要应写入剪贴板");
    assert!(summary.contains(env!("CARGO_PKG_VERSION")), "缺少应用版本：{summary}");
    assert!(summary.contains(std::env::consts::OS) && summary.contains(std::env::consts::ARCH), "缺少平台：{summary}");
    assert!(summary.contains("Claude Code"), "缺少当前 Agent：{summary}");
    assert!(summary.contains("本机命令已找到") || summary.contains("本机命令未找到"), "缺少本机命令状态：{summary}");
    assert!(summary.contains("当前模型：claude-sonnet-4"), "缺少当前模型：{summary}");
    assert!(summary.contains("思考档位：high"), "缺少思考档位：{summary}");
    assert!(summary.contains("桥接脚本：存在") || summary.contains("桥接脚本：缺失"), "缺少桥接状态：{summary}");
    assert!(summary.contains("最近失败：有"), "最近失败只应报告有无：{summary}");
    assert!(!summary.contains("第二行") && !summary.contains("SECRET-ERROR-LINE") && !summary.contains("已过期"), "不应包含任何错误文本：{summary}");
    for secret in [
        "SECRET-SYSTEM-PROMPT", "/Users/private/secret-workspace", "secret-other-model",
        "sk-secret-token-123456", "sk-secret-api-key-654321", "auth.json", "Bearer ",
        "/Users/private/error-workspace", "sk-error-secret-9f3a2b",
    ] {
        assert!(!summary.contains(secret), "诊断摘要泄露了 {secret}：{summary}");
    }
    if let Ok(path) = std::env::var("PATH") {
        assert!(!summary.contains(&path), "诊断摘要不能包含完整环境变量：{summary}");
    }
    ctx.frame(&mut target, &mut window);
    let rendered = all_text(&ctx);
    assert!(rendered.contains("已复制"), "点击后应显示已复制反馈：\n{rendered}");
    assert!(ctx.accessibility().nodes.iter().any(|(_, n)| n.role() == Role::Button && n.label() == Some("复制诊断摘要")),
        "复制后按钮仍保留 aria_label");
    window.app.navigate(&window.db, "chat");
    assert!(!window.app.diag_copied, "离开设置页应重置已复制状态");
}

#[cfg(test)]
#[test]
fn diagnostic_summary_reports_no_failure_without_error_text() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    store::put(&db, "aiChatSessions", &serde_json::json!([{
        "title": "排障会话",
        "archived": false,
        "turns": [{
            "question": "问题", "answer": "回答", "provider": "pi", "usage": "", "session": "",
            "error": ""
        }]
    }])).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    let summary = app.diagnostic_summary(&db);
    assert!(summary.contains("最近失败：无"), "无失败时应报告无：{summary}");
}

#[cfg(test)]
fn draft_backup_window() -> (cpui::Context, cpui::Offscreen, Window) {
    use cpui::{Context, Offscreen};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let cwd = format!("{}/doggy-toolbox-draft-test-{}", std::env::temp_dir().display(), std::process::id());
    store::put(&db, "aiSettings", &serde_json::json!({"cwd": cwd})).unwrap();
    store::put(&db, "aiChatSessions", &serde_json::json!([{
        "title": "草稿测试", "archived": false,
        "turns": [{"question": "测试", "answer": "答复", "provider": "pi", "usage": "", "session": "", "error": ""}]
    }])).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    let (mut theme, _) = app.themes();
    theme.motion = 0.;
    app.ai.assistant.open_chat(0);
    let mut window = Window::new(db, app);
    let mut ctx = Context::new(theme);
    let mut target = Offscreen::new(960., 780., 1.).unwrap();
    for _ in 0..3 { ctx.frame(&mut target, &mut window); }
    assert_eq!(window.app.page, "chat");
    (ctx, target, window)
}

#[cfg(test)]
fn window_text(ctx: &cpui::Context) -> String {
    ctx.accessibility().nodes.iter()
        .filter_map(|(_, n)| n.value().or_else(|| n.label()))
        .collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
fn click_button(ctx: &mut cpui::Context, target: &mut cpui::Offscreen, window: &mut Window, label: &str) {
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    let id = ctx.accessibility().nodes.iter()
        .find(|(_, n)| n.role() == Role::Button && (n.label() == Some(label) || n.value() == Some(label)))
        .unwrap_or_else(|| panic!("没有 {label}")).0;
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
    }));
    for _ in 0..3 { ctx.frame(target, window); }
}

#[cfg(test)]
fn type_draft(ctx: &mut cpui::Context, target: &mut cpui::Offscreen, window: &mut Window, text: &str) {
    use cpui::accesskit::Role;
    let r = ctx.accessibility().nodes.iter()
        .find(|(_, n)| n.role() == Role::MultilineTextInput)
        .unwrap_or_else(|| panic!("缺少输入区")).1.bounds().unwrap();
    ctx.input.pointer = Some((((r.x0 + r.x1) * 0.5) as f32, ((r.y0 + r.y1) * 0.5) as f32));
    ctx.input.down = true;
    ctx.input.pressed = true;
    ctx.frame(target, window);
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(target, window);
    ctx.input.text.push_str(text);
    for _ in 0..3 { ctx.frame(target, window); }
    let rendered = window_text(ctx);
    assert!(rendered.contains(text), "输入未显示：{rendered}");
    let saved: serde_json::Value = store::get(&window.db, "aiChatSessions").unwrap();
    assert!(saved[0].get("draft").is_none(), "正常输入应保持防抖，不应立即写库");
}

#[cfg(test)]
#[test]
fn leaving_chat_flushes_pending_draft() {
    let (mut ctx, mut target, mut window) = draft_backup_window();
    type_draft(&mut ctx, &mut target, &mut window, "离页前的修改");
    click_button(&mut ctx, &mut target, &mut window, "AI 设置");
    assert_eq!(window.app.page, "settings");
    let saved: serde_json::Value = store::get(&window.db, "aiChatSessions").unwrap();
    assert_eq!(saved[0]["draft"], "离页前的修改");
}

#[cfg(test)]
#[test]
fn leaving_chat_reports_draft_save_failure_once() {
    let (mut ctx, mut target, mut window) = draft_backup_window();
    type_draft(&mut ctx, &mut target, &mut window, "离页失败的修改");
    window.db.execute_batch("PRAGMA query_only = ON").unwrap();
    click_button(&mut ctx, &mut target, &mut window, "AI 设置");
    assert_eq!(window.app.page, "settings");
    assert_eq!(window.app.notice, DRAFT_UNSAVED_NOTICE);
    let rendered = window_text(&ctx);
    assert_eq!(rendered.matches(DRAFT_UNSAVED_NOTICE).count(), 1, "设置页应显示一次草稿未保存提示：\n{rendered}");
    assert!(store::get::<serde_json::Value>(&window.db, "aiChatSessions").unwrap()[0].get("draft").is_none());
    // 恢复可写后停在非对话页不会每帧重试，草稿仍留在内存中，等关窗时重试。
    window.db.execute_batch("PRAGMA query_only = OFF").unwrap();
    for _ in 0..3 { ctx.frame(&mut target, &mut window); }
    assert!(store::get::<serde_json::Value>(&window.db, "aiChatSessions").unwrap()[0].get("draft").is_none());
}

#[cfg(test)]
#[test]
fn search_input_flushes_pending_draft() {
    let (mut ctx, mut target, mut window) = draft_backup_window();
    type_draft(&mut ctx, &mut target, &mut window, "搜索前的修改");
    ctx.input.shortcuts.push(Shortcut::command('k'));
    for _ in 0..2 { ctx.frame(&mut target, &mut window); }
    ctx.input.text.push_str("草稿");
    for _ in 0..2 { ctx.frame(&mut target, &mut window); }
    assert_eq!(window.app.query, "草稿");
    let saved: serde_json::Value = store::get(&window.db, "aiChatSessions").unwrap();
    assert_eq!(saved[0]["draft"], "搜索前的修改");
}

#[cfg(test)]
#[test]
fn close_requested_flushes_pending_draft() {
    let (mut ctx, mut target, mut window) = draft_backup_window();
    type_draft(&mut ctx, &mut target, &mut window, "关窗前的修改");
    assert!(cpui::App::close_requested(&mut window, cpui::Window::MAIN));
    let saved: serde_json::Value = store::get(&window.db, "aiChatSessions").unwrap();
    assert_eq!(saved[0]["draft"], "关窗前的修改");
}

#[cfg(test)]
#[test]
fn close_requested_retries_until_draft_saved() {
    let (mut ctx, mut target, mut window) = draft_backup_window();
    type_draft(&mut ctx, &mut target, &mut window, "关窗失败的修改");
    window.db.execute_batch("PRAGMA query_only = ON").unwrap();
    assert!(!cpui::App::close_requested(&mut window, cpui::Window::MAIN), "只读时第一次关窗应拒绝");
    assert!(!cpui::App::close_requested(&mut window, cpui::Window::MAIN), "只读时再次关窗仍应重试并拒绝");
    assert_eq!(window.app.notice, DRAFT_UNSAVED_NOTICE);
    ctx.frame(&mut target, &mut window);
    let rendered = window_text(&ctx);
    assert_eq!(rendered.matches(DRAFT_UNSAVED_NOTICE).count(), 1, "关窗失败提示应显示一次：\n{rendered}");
    assert!(store::get::<serde_json::Value>(&window.db, "aiChatSessions").unwrap()[0].get("draft").is_none());
    window.db.execute_batch("PRAGMA query_only = OFF").unwrap();
    assert!(cpui::App::close_requested(&mut window, cpui::Window::MAIN), "恢复可写后关窗应放行");
    let saved: serde_json::Value = store::get(&window.db, "aiChatSessions").unwrap();
    assert_eq!(saved[0]["draft"], "关窗失败的修改");
}

#[cfg(test)]
#[test]
fn switching_chat_keeps_unsaved_draft_for_close_retry() {
    let (mut ctx, mut target, mut window) = draft_backup_window();
    type_draft(&mut ctx, &mut target, &mut window, "切会话前的修改");
    window.db.execute_batch("PRAGMA query_only = ON").unwrap();
    click_button(&mut ctx, &mut target, &mut window, "新对话");
    assert!(store::get::<serde_json::Value>(&window.db, "aiChatSessions").unwrap()[0].get("draft").is_none());
    window.db.execute_batch("PRAGMA query_only = OFF").unwrap();
    assert!(cpui::App::close_requested(&mut window, cpui::Window::MAIN), "切会话写失败后关窗应重试写入");
    let saved: serde_json::Value = store::get(&window.db, "aiChatSessions").unwrap();
    assert_eq!(saved[0]["draft"], "切会话前的修改");
}
