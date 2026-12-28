//! 资料库四页的真实 CPUI 交互验证：离屏渲染 + 指针事件拖拽 + 内存库回读。
//!
//! 所有用例只使用内存 SQLite 与固定测试主密钥，不读写真实数据库、钥匙串或外网；
//! 拖拽通过 `Context::input` 的 pressed/down/released 驱动真实 `drag_source`/`drop_target`
//! 管线，不调用模块内部的 reorder 方法绕过界面。

use std::sync::Arc;

use cpui::accesskit::{Node, Role};
use cpui::{App, Context, Offscreen, Theme, Ui};
use rusqlite::Connection;
use serde_json::json;

use crate::commands::CommandsState;
use crate::credentials::{CredentialsState, KeyProvider};
use crate::http::HttpState;
use crate::{Library, storage};

/// 隔离测试主密钥：只在内存中使用，绝不读取系统钥匙串。
struct TestKeyProvider([u8; 32]);

impl KeyProvider for TestKeyProvider {
    fn master_key(&self) -> Result<[u8; 32], String> {
        Ok(self.0)
    }
}

fn test_provider() -> Arc<dyn KeyProvider> {
    Arc::new(TestKeyProvider([7u8; 32]))
}

fn memory_db() -> Connection {
    let db = Connection::open_in_memory().expect("打开内存库");
    db.execute(
        "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
        [],
    )
    .expect("建表");
    db
}

/// 测试用最小应用：按宿主约束提供 760 宽、纵向滚动的容器并渲染资料库单页。
struct LibraryApp {
    library: Library,
    db: Connection,
    page: &'static str,
}

impl App for LibraryApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let page = self.page;
        let app = &mut self.library;
        let db = &self.db;
        ui.column().w(760).p(16).gap(12).children(|ui| {
            app.ui(ui, page, db);
        });
    }
}

struct Harness {
    ctx: Context,
    target: Offscreen,
    app: LibraryApp,
}

impl Harness {
    fn new(db: Connection, page: &'static str, theme: Theme) -> Self {
        let library =
            Library::load_with_key_provider(&db, test_provider()).expect("加载测试资料库");
        let mut harness = Harness {
            ctx: Context::new(theme),
            target: Offscreen::new(760.0, 1600.0, 1.0).expect("创建离屏目标"),
            app: LibraryApp { library, db, page },
        };
        // 第一帧完成布局与命中域，第二帧按真实指针命中处理交互。
        harness.frame();
        harness.frame();
        harness
    }

    fn frame(&mut self) {
        self.ctx.frame(&mut self.target, &mut self.app);
    }

    /// 读取当前无障碍树里所有节点，供文本/标题/空态断言使用。
    fn nodes(&self) -> Vec<Node> {
        self.ctx
            .accessibility()
            .nodes
            .into_iter()
            .map(|(_, node)| node)
            .collect()
    }

    fn all_text(&self) -> String {
        self.nodes()
            .iter()
            .filter_map(|node| node.value().or_else(|| node.label()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// 找到可见文本节点的中心点（卡片标题、徽章等 Label 的 bounds）。
    fn point_of(&self, text: &str) -> (f32, f32) {
        let tree = self.ctx.accessibility();
        for (_, node) in &tree.nodes {
            if node.role() != Role::Label {
                continue;
            }
            let matches =
                node.value().as_deref() == Some(text) || node.label().as_deref() == Some(text);
            if matches && let Some(rect) = node.bounds() {
                return (
                    ((rect.x0 + rect.x1) / 2.0) as f32,
                    ((rect.y0 + rect.y1) / 2.0) as f32,
                );
            }
        }
        panic!(
            "找不到文本节点 {text:?}；当前界面文本：\n{}",
            self.all_text()
        );
    }

    fn click(&mut self, label: &str) {
        use cpui::accesskit::{Action, ActionRequest, TreeId};
        let id = self.ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label))
            .unwrap_or_else(|| panic!("找不到按钮 {label}")).0;
        assert!(self.ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        self.frame();
        self.frame();
    }

    fn set_input(&mut self, role: Role, current_value: &str, new_value: &str) {
        use cpui::accesskit::{Action, ActionData, ActionRequest, TreeId};
        let id = self.ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == role && n.value() == Some(current_value))
            .unwrap_or_else(|| panic!("找不到输入框({role:?}) 当前值={current_value:?}")).0;
        assert!(self.ctx.accessibility_action(ActionRequest {
            action: Action::SetValue,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: Some(ActionData::Value(new_value.into())),
        }));
        self.frame();
        self.frame();
    }

    /// 真实指针拖拽：在源卡片上按下 -> 移到目标卡片（超过 4px 拖拽阈值）-> 松手落点。
    fn drag_card(&mut self, source: &str, target: &str) {
        let from = self.point_of(source);
        let to = self.point_of(target);

        self.ctx.input.pointer = Some(from);
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.frame();

        self.ctx.input.pointer = Some(to);
        self.ctx.input.down = true;
        self.frame();

        self.ctx.input.pointer = Some(to);
        self.ctx.input.released = true;
        self.ctx.input.down = false;
        self.frame();

        // 重排与状态提示在落点帧之后生效，再渲染一帧核对界面文本。
        self.frame();
    }
}

fn read_payload(db: &Connection, key: &str) -> String {
    storage::read_document(db, key)
        .expect("读取文档键")
        .expect("文档键应已写入")
}

fn seed_commands(db: &Connection) {
    let timestamp = "2026-01-01T00:00:00Z";
    storage::write_document(
        db,
        storage::KEY_COMMANDS,
        &json!({
            "version": 1,
            "updatedAt": timestamp,
            "tabs": [
                {"id": "default", "name": "默认分组", "order": 0, "createdAt": timestamp, "updatedAt": timestamp},
                {"id": "tab-a", "name": "分组 A", "order": 1, "createdAt": timestamp, "updatedAt": timestamp},
                {"id": "tab-b", "name": "分组 B", "order": 2, "createdAt": timestamp, "updatedAt": timestamp}
            ],
            "commands": []
        }),
    )
    .unwrap();
}

fn seed_http(db: &Connection) {
    let timestamp = "2026-01-01T00:00:00Z";
    storage::write_document(
        db,
        storage::KEY_HTTP_COLLECTIONS,
        &json!({
            "version": 1,
            "updatedAt": timestamp,
            "collections": [
                {"id": "default", "name": "默认集合", "description": "", "order": 0, "createdAt": timestamp, "updatedAt": timestamp},
                {"id": "col-a", "name": "集合 A", "description": "", "order": 1, "createdAt": timestamp, "updatedAt": timestamp},
                {"id": "col-b", "name": "集合 B", "description": "", "order": 2, "createdAt": timestamp, "updatedAt": timestamp}
            ],
            "requests": [],
            "environments": [],
            "history": []
        }),
    )
    .unwrap();
}

fn seed_credentials(db: &Connection) {
    let timestamp = "2026-01-01T00:00:00Z";
    storage::write_document(
        db,
        storage::KEY_CREDENTIALS,
        &json!({
            "version": 1,
            "updatedAt": timestamp,
            "secretEncoding": "plain",
            "credentials": [
                {
                    "id": "cred-a", "service": "服务 A", "url": "https://a.example.com",
                    "account": "alice", "passwordSecret": "pw-a", "passwordEncoding": "plain",
                    "extra": [], "order": 0, "createdAt": timestamp, "updatedAt": timestamp
                },
                {
                    "id": "cred-b", "service": "服务 B", "url": "https://b.example.com",
                    "account": "bob", "passwordSecret": "pw-b", "passwordEncoding": "plain",
                    "extra": [], "order": 1, "createdAt": timestamp, "updatedAt": timestamp
                },
                {
                    "id": "cred-c", "service": "服务 C", "url": "https://c.example.com",
                    "account": "carol", "passwordSecret": "pw-c", "passwordEncoding": "plain",
                    "extra": [], "order": 2, "createdAt": timestamp, "updatedAt": timestamp
                }
            ]
        }),
    )
    .unwrap();
}

#[test]
fn credential_confirmation_does_not_write_before_commit() {
    let db = memory_db();
    seed_credentials(&db);
    let mut h = Harness::new(db, "credentials", Theme::dark());
    let original = read_payload(&h.app.db, storage::KEY_CREDENTIALS);
    h.click("删除");
    assert!(h.nodes().iter().any(|n| n.role() == Role::Dialog));
    h.click("取消");
    assert_eq!(read_payload(&h.app.db, storage::KEY_CREDENTIALS), original);
    h.click("删除");
    h.click("确认删除");
    let after = read_payload(&h.app.db, storage::KEY_CREDENTIALS);
    assert!(!after.contains("cred-a"));
    assert!(after.contains("cred-b") && after.contains("cred-c"));
}

#[test]
fn pointer_drag_reorders_command_tabs_and_persists() {
    let db = memory_db();
    seed_commands(&db);
    let mut harness = Harness::new(db, "commands", Theme::light());

    // 拖「分组 A」到「分组 B」上：按 Web splice 规则变为 默认分组、分组 B、分组 A。
    harness.drag_card("分组 A", "分组 B");

    assert!(
        harness.all_text().contains("已调整分组顺序"),
        "界面应显示分组重排成功提示：\n{}",
        harness.all_text()
    );
    let raw = read_payload(&harness.app.db, storage::KEY_COMMANDS);
    let reloaded = CommandsState::load(Some(&raw)).expect("回读命令文档");
    let names: Vec<String> = reloaded
        .doc
        .tabs
        .iter()
        .map(|tab| tab.name.clone())
        .collect();
    assert_eq!(names, vec!["默认分组", "分组 B", "分组 A"]);
    let orders: Vec<i64> = reloaded.doc.tabs.iter().map(|tab| tab.order).collect();
    assert_eq!(orders, vec![0, 1, 2]);
}

#[test]
fn pointer_drag_reorders_http_collections_and_persists() {
    let db = memory_db();
    seed_http(&db);
    let mut harness = Harness::new(db, "http", Theme::light());

    harness.drag_card("集合 A", "集合 B");

    assert!(
        harness.all_text().contains("已调整集合顺序"),
        "界面应显示集合重排成功提示：\n{}",
        harness.all_text()
    );
    let raw = read_payload(&harness.app.db, storage::KEY_HTTP_COLLECTIONS);
    let reloaded = HttpState::load(Some(&raw)).expect("回读 HTTP 文档");
    let names: Vec<String> = reloaded
        .doc
        .collections
        .iter()
        .map(|collection| collection.name.clone())
        .collect();
    assert_eq!(names, vec!["默认集合", "集合 B", "集合 A"]);
    let orders: Vec<i64> = reloaded
        .doc
        .collections
        .iter()
        .map(|collection| collection.order)
        .collect();
    assert_eq!(orders, vec![0, 1, 2]);
}

#[test]
fn pointer_drag_reorders_credentials_and_persists_encrypted_with_isolated_key() {
    let db = memory_db();
    seed_credentials(&db);
    let mut harness = Harness::new(db, "credentials", Theme::light());

    harness.drag_card("服务 A", "服务 C");

    assert!(
        harness.all_text().contains("已调整凭证顺序"),
        "界面应显示凭证重排成功提示：\n{}",
        harness.all_text()
    );
    let raw = read_payload(&harness.app.db, storage::KEY_CREDENTIALS);
    // 落盘必须是测试密钥加密后的密文，不能出现明文密码。
    assert!(!raw.contains("pw-a"), "凭证密文落盘不得含明文密码");
    assert!(!raw.contains("pw-b"));
    assert!(!raw.contains("pw-c"));
    let reloaded =
        CredentialsState::load_with_key_provider(Some(&raw), test_provider()).expect("回读凭证");
    let services: Vec<String> = reloaded
        .credentials
        .iter()
        .map(|item| item.service.clone())
        .collect();
    assert_eq!(services, vec!["服务 B", "服务 C", "服务 A"]);
    let orders: Vec<i64> = reloaded.credentials.iter().map(|item| item.order).collect();
    assert_eq!(orders, vec![0, 1, 2]);
}

#[test]
fn pages_skip_host_title_heading_and_render_empty_states_in_both_themes() {
    for theme in [Theme::light(), Theme::dark()] {
        // 空库：核对四页空态反馈且页面不再输出与宿主重复的模块标题。
        for page in ["commands", "credentials", "prompts", "http"] {
            let db = memory_db();
            let library = Library::load_with_key_provider(&db, test_provider()).expect("加载空库");
            let mut app = LibraryApp { library, db, page };
            let mut target = Offscreen::new(760.0, 1600.0, 1.0).expect("创建离屏目标");
            let mut ctx = Context::new(theme);
            ctx.frame(&mut target, &mut app);
            let tree = ctx.accessibility();
            let headings: Vec<String> = tree
                .nodes
                .iter()
                .filter(|(_, node)| node.role() == Role::Heading)
                .filter_map(|(_, node)| node.label().map(str::to_string))
                .collect();
            let duplicated = ["命令库", "凭证库", "Prompt 模板库", "HTTP 集合"];
            assert!(
                !headings
                    .iter()
                    .any(|heading| duplicated.contains(&heading.as_str())),
                "{page} 不应重复宿主标题，实际标题：{headings:?}"
            );
            let texts: String = tree
                .nodes
                .iter()
                .filter_map(|(_, node)| node.value().or_else(|| node.label()))
                .collect::<Vec<_>>()
                .join("\n");
            match page {
                "commands" => assert!(
                    texts.contains("当前分组还没有命令"),
                    "命令页空态缺失：{texts}"
                ),
                "credentials" => assert!(texts.contains("还没有凭证"), "凭证页空态缺失：{texts}"),
                "http" => assert!(
                    texts.contains("当前集合还没有请求") && texts.contains("还没有执行历史"),
                    "HTTP 页空态缺失：{texts}"
                ),
                _ => {}
            }
        }
    }
}

fn seed_http_environments(db: &Connection) {
    let timestamp = "2026-01-01T00:00:00Z";
    storage::write_document(
        db,
        storage::KEY_HTTP_COLLECTIONS,
        &json!({
            "version": 1,
            "updatedAt": timestamp,
            "collections": [
                {"id": "default", "name": "默认集合", "description": "", "order": 0, "createdAt": timestamp, "updatedAt": timestamp}
            ],
            "requests": [],
            "environments": [
                {
                    "id": "env-a",
                    "name": "开发环境A",
                    "variables": [
                        {"id": "va1", "key": "api_host_a", "value": "https://dev-a.invalid", "enabled": true, "description": ""}
                    ],
                    "order": 0,
                    "createdAt": timestamp,
                    "updatedAt": timestamp
                },
                {
                    "id": "env-b",
                    "name": "预发环境B",
                    "variables": [
                        {"id": "vb1", "key": "staging_flag_b", "value": "true", "enabled": true, "description": ""}
                    ],
                    "order": 1,
                    "createdAt": timestamp,
                    "updatedAt": timestamp
                }
            ],
            "history": []
        }),
    )
    .unwrap();
}

#[test]
fn http_search_open_environment_a_and_b_keeps_execution_environment_unchanged() {
    let db = memory_db();
    seed_http_environments(&db);
    let mut h = Harness::new(db, "http", Theme::light());

    // 先将当前执行环境设为环境 A。
    h.app.library.http_ui.selected_environment = "env-a".to_string();
    h.frame();

    // 1. 按环境 B 的变量名搜索并打开：表单应可见、填充 B 的数据，但运行环境仍保持 env-a。
    let hits_b = h.app.library.search("staging_flag_b");
    assert_eq!(
        hits_b,
        vec![("http".to_string(), "env-b".to_string(), "环境：预发环境B".to_string())]
    );
    h.app.library.open(&hits_b[0].0, &hits_b[0].1);
    h.frame();
    h.frame();

    let text = h.all_text();
    assert!(text.contains("编辑环境变量"), "搜索打开环境后表单未显示：{text}");
    assert!(text.contains("预发环境B"), "表单未填充环境 B 名称：{text}");
    assert!(text.contains("staging_flag_b: true"), "表单未填充环境 B 变量：{text}");
    assert_eq!(h.app.library.http_ui.selected_environment, "env-a");

    // 2. 点击取消：关闭表单、未落库、运行环境仍为 env-a。
    let raw_before = read_payload(&h.app.db, storage::KEY_HTTP_COLLECTIONS);
    h.click("取消");
    assert!(!h.app.library.http_ui.editing_environment);
    assert!(!h.all_text().contains("编辑环境变量"));
    assert_eq!(h.app.library.http_ui.selected_environment, "env-a");
    assert_eq!(read_payload(&h.app.db, storage::KEY_HTTP_COLLECTIONS), raw_before);

    // 3. 按环境 B 名称搜索并打开，修改名称和变量并保存：落库可重读，但运行环境不切到 env-b。
    let hits_b_name = h.app.library.search("预发环境B");
    assert_eq!(hits_b_name, hits_b);
    h.app.library.open(&hits_b_name[0].0, &hits_b_name[0].1);
    h.frame();
    h.frame();

    h.set_input(Role::TextInput, "预发环境B", "预发环境B-已改");
    h.set_input(
        Role::MultilineTextInput,
        "staging_flag_b: true",
        "staging_flag_b: false\nextra_b: ok",
    );
    h.click("保存环境");

    assert!(!h.app.library.http_ui.editing_environment);
    assert!(h.all_text().contains("已保存环境"));
    assert_eq!(
        h.app.library.http_ui.selected_environment, "env-a",
        "保存已有环境 B 不得误切换当前执行环境 A"
    );

    let raw_after = read_payload(&h.app.db, storage::KEY_HTTP_COLLECTIONS);
    let reloaded = HttpState::load(Some(&raw_after)).expect("回读 HTTP 文档");
    let env_b = reloaded.find_environment("env-b").expect("环境 B 应存在");
    assert_eq!(env_b.name, "预发环境B-已改");
    assert_eq!(env_b.variables.len(), 2);
    assert_eq!(env_b.variables[0].key, "staging_flag_b");
    assert_eq!(env_b.variables[0].value, "false");
    assert_eq!(env_b.variables[1].key, "extra_b");
    assert_eq!(env_b.variables[1].value, "ok");

    // 4. 在未选中任何运行环境时，搜索打开环境 A 查看并保存：运行环境仍保持空（不使用环境）。
    h.app.library.http_ui.selected_environment.clear();
    h.frame();
    let hits_a = h.app.library.search("api_host_a");
    assert_eq!(
        hits_a,
        vec![("http".to_string(), "env-a".to_string(), "环境：开发环境A".to_string())]
    );
    h.app.library.open(&hits_a[0].0, &hits_a[0].1);
    h.frame();
    h.frame();
    assert!(h.all_text().contains("开发环境A"));
    assert!(h.app.library.http_ui.selected_environment.is_empty());
    h.click("保存环境");
    assert!(
        h.app.library.http_ui.selected_environment.is_empty(),
        "未选执行环境时保存已有环境 A 仍应保持不使用环境"
    );
}
