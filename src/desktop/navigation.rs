//! 工作区只决定侧栏显示什么，具体页签、表单与编辑状态仍归业务模块。
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Space { Tools, Ledger, Tasks }

const SPACES: [(Space, &str, &str, Icon); 3] = [
    (Space::Tools, "狗狗工具箱", "工具", Icon::Wrench),
    (Space::Ledger, "猫猫存金罐", "记账", Icon::Wallet),
    (Space::Tasks, "牛牛待办", "待办", Icon::Checklist),
];

// 页面只归属一个域；AI 与全局入口是公共页，挂在各工作区底部且不改变当前工作区。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner { Toolbox, Ledger, Tasks, Ai, Global }

impl Owner {
    fn of(page: &str) -> Self {
        match page {
            "ledger" => Self::Ledger,
            "tasks" => Self::Tasks,
            "chat" | "usage" => Self::Ai,
            "backup" | "settings" => Self::Global,
            _ => Self::Toolbox,
        }
    }
}

fn is_public(page: &str) -> bool {
    matches!(Owner::of(page), Owner::Ai | Owner::Global)
}

impl Space {
    fn entry(self) -> &'static str {
        match self { Self::Tools => "home", Self::Ledger => "ledger", Self::Tasks => "tasks" }
    }
    pub(super) fn title(self) -> &'static str { SPACES[self as usize].1 }
    // 搜索结果与快捷键也走同一条路由，公共页不改变所属工作区。
    pub(super) fn for_page(self, page: &str) -> Self {
        match Owner::of(page) {
            Owner::Ledger => Self::Ledger,
            Owner::Tasks => Self::Tasks,
            Owner::Toolbox => Self::Tools,
            Owner::Ai | Owner::Global => self,
        }
    }
}

impl Desktop {
    pub(super) fn space_switch(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        // 公共页不选中任何分段，点击原工作区也能返回。
        let mut next = (!is_public(&self.page)).then_some(self.space);
        if ui.segmented(&mut next).w_fill().small().aria_label("切换工作区").children(|group| {
            for (space, title, short, _) in SPACES {
                group.item(Some(space), short).aria_label(title).tooltip(title);
            }
        }) && let Some(next) = next {
            self.navigate(db, next.entry());
        }
    }

    pub(super) fn compact_nav(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        for (space, title, _, icon) in SPACES {
            let b = ui.button(title).icon(icon).icon_only().tooltip(title);
            let b = if space == self.space && !is_public(&self.page) {
                b.primary()
            } else { b.ghost() };
            if b.clicked() { self.navigate(db, space.entry()); }
        }
        ui.separator();
        for &(key, name, icon) in NAV {
            if !is_public(key) { continue; }
            let b = ui.button(name).icon(icon).icon_only().tooltip(name);
            let b = if self.page == key { b.primary() } else { b.ghost() };
            if b.clicked() { self.navigate(db, key); }
        }
    }

    pub(super) fn space_menu(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        let space = self.space;
        let current = self.query.trim().is_empty().then_some(self.page.as_str());
        let mut selected = current;
        // 只移动新菜单，不同时绘制两套可点击区域。减少动态效果时直接到位。
        let target = space as usize as f32 * 0.5;
        let shift = target - ui.animate_with("workspace", target, cpui::Motion::new(0.32));
        ui.key(space, |ui| {
            ui.scroll().fill().gap(3).translate(14. * shift, 0).opacity(1. - 0.32 * shift.abs()).children(|ui| {
                match space {
                    Space::Ledger => {
                        if self.ledger.sidebar(ui, current == Some("ledger")) { selected = Some("ledger"); }
                    }
                    Space::Tasks => {
                        if self.tasks.sidebar(ui, current == Some("tasks")) { selected = Some("tasks"); }
                    }
                    Space::Tools => for &(key, name, icon) in NAV {
                        if Owner::of(key) != Owner::Toolbox { continue; }
                        if key == "commands" { ui.sidebar_label("资料库"); }
                        let count = match key {
                            "favorites" => self.prefs.favorites.len(),
                            "recent" => self.prefs.recent.len(),
                            _ => 0,
                        };
                        let item = ui.sidebar_item(&mut selected, Some(key), name).icon(icon);
                        if count > 0 { item.badge(count); }
                    },
                }
            });
        });
        ui.separator();
        for &(key, name, icon) in NAV {
            if is_public(key) {
                ui.sidebar_item(&mut selected, Some(key), name).icon(icon);
            }
        }
        if selected != current && let Some(key) = selected {
            let page = key.to_owned();
            self.navigate(db, &page);
        }
    }
}

#[test]
fn usage_is_public_and_keeps_workspace() {
    for space in [Space::Tools, Space::Ledger, Space::Tasks] {
        assert!(space.for_page("usage") == space);
    }
}

#[test]
fn public_entries_keep_workspace_from_every_space() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    for (entry, space) in [("home", Space::Tools), ("ledger", Space::Ledger), ("tasks", Space::Tasks)] {
        app.navigate(&db, entry);
        assert!(app.page == entry && app.space == space);
        for page in ["chat", "usage", "backup", "settings"] {
            app.navigate(&db, page);
            assert_eq!(app.page, page);
            assert!(app.space == space, "{entry} 进入 {page} 后工作区变了");
            assert!(app.query.is_empty());
        }
        // 从公共页回到原工作区入口，仍落在同一工作区。
        app.navigate(&db, entry);
        assert!(app.page == entry && app.space == space);
    }
    assert!(app.prefs.recent.is_empty());
}

#[test]
fn page_ownership_and_cross_workspace_routes() {
    for space in [Space::Tools, Space::Ledger, Space::Tasks] {
        assert!(space.for_page("ledger") == Space::Ledger);
        assert!(space.for_page("tasks") == Space::Tasks);
        for page in ["chat", "usage", "backup", "settings"] {
            assert!(space.for_page(page) == space, "{page} 不应切换工作区");
        }
        for page in ["home", "favorites", "recent", "audio", "video", "commands", "credentials", "prompts", "http"] {
            assert!(space.for_page(page) == Space::Tools, "{page} 应归工具箱");
        }
        for &(key, _, _) in TOOLS {
            assert!(space.for_page(key) == Space::Tools, "{key} 应归工具箱");
        }
    }
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "ledger");
    assert!(app.page == "ledger" && app.space == Space::Ledger);
    app.navigate(&db, "tasks");
    assert!(app.page == "tasks" && app.space == Space::Tasks);
    app.navigate(&db, "home");
    assert!(app.page == "home" && app.space == Space::Tools);
    // 跨区搜索点开其它区入口：切到目标工作区并清空搜索词。
    app.navigate(&db, "tasks");
    app.query = "预算".into();
    app.navigate(&db, "ledger");
    assert!(app.page == "ledger" && app.space == Space::Ledger && app.query.is_empty());
    // 跨区搜索点开工具：落到工具箱，搜索词随路由移出输入框。
    app.query = "uuid".into();
    app.navigate(&db, "uuid");
    assert!(app.page == "uuid" && app.space == Space::Tools && app.query.is_empty());
    app.navigate(&db, "tasks");
    assert!(app.page == "tasks" && app.space == Space::Tasks);
    app.navigate(&db, "ledger");
    for page in ["audio", "video", "commands"] {
        app.navigate(&db, page);
        assert!(app.page == page && app.space == Space::Tools);
    }
}
