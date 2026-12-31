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
use cpui::{App, Bitmap, IconName as Icon, Key, Shortcut, Ui};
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

#[derive(Default, Serialize, Deserialize)]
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
    reduce_motion: bool,
    hide_pet: bool,
    pet_position: Option<(f32, f32)>,
    wallpaper_strength: Option<u8>,
    wallpaper_blur: Option<u8>,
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
    // 全局搜索结果按查询词缓存，避免每帧重扫全部会话正文。
    chat_search: (String, Vec<crate::ai::ChatHit>),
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
            chat_search: (String::new(), Vec::new()),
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
        self.space = self.space.for_page(page);
        self.page = page.into();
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
        let search_key = ui.shortcut_pressed(Shortcut::command('k'));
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
            let is_chat = page == "chat";
            // 主内容视口：底层固定氛围画布已在整窗后方绘制，前景滚动面板独立移动且不带走背景。
            ui.column().fill().overflow_hidden().children(|ui| {
                if is_chat {
                    // 会话栏和消息各自滚动，输入区固定在底部；宿主只分配剩余视口。
                    ui.key("chat", |ui| {
                        ui.column().fill().children(|ui| {
                            if !app.notice.is_empty() { ui.alert(&app.notice).warning(); }
                            if app.ai.assistant.ui(ui, db) {
                                app.ai_settings = true;
                                app.navigate(db, "settings");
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
