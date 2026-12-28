//! 狗狗百宝箱资料库模块（doggy-library）。
//!
//! 独立承载四类资料：命令库、凭证库、Prompt 模板库、HTTP 集合库。
//! 持久化只在父级提供的 `app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)` 表内
//! 读写 `commands` / `credentials` / `prompts` / `httpCollections` 四个 JSON 文档键。
//!
//! 界面由本库通过 CPUI 自行渲染；父级只负责提供宽度最小约 760、高度自适应的纵向滚动容器。

use cpui::Ui;
use rusqlite::Connection;

mod commands;
mod credentials;
mod http;
mod prompts;
mod storage;
#[cfg(test)]
mod ui_interaction_tests;
mod ui_kit;
mod util;

/// 供宿主在事务中导入 Web 格式凭证段 `{credentials:[...]}`（`passwordEncoding: "plain"`）。
/// 读取 `credentials` 文档同一路径经 `CredentialsState::load` 归一化后由 `save`
/// 用系统钥匙串主密钥 AES-256-GCM 加密落库，返回导入的凭证条数。
/// 结构非法、钥匙串不可用、加解密失败均返回错误且不写库（不回退明文），错误信息与日志不包含密码字段。
pub fn import_credentials(db: &Connection, raw: &str) -> Result<usize, String> {
    credentials::import_credentials(db, raw)
}

/// 资料库模块状态与界面状态。
///
/// 调用顺序：`Library::load(db)` 读取四个文档键；父级在每帧渲染时调用
/// `ui(ui, page, db)`，其中 `page` 取 `commands` / `credentials` / `prompts` / `http`；
/// 父级搜索弹窗调用 `search(query)` 拿到 `(page, id, title)` 后调用 `open(page, id)`；
/// AI 复核面板调用 `review(page)` 获取当前选中条目的非敏感复核草稿（HTTP 页面当前选中请求）。
pub struct Library {
    commands: commands::CommandsState,
    commands_ui: commands::CommandsUi,
    credentials: credentials::CredentialsState,
    credentials_ui: credentials::CredentialsUi,
    prompts: prompts::PromptsState,
    prompts_ui: prompts::PromptsUi,
    http: http::HttpState,
    http_ui: http::ui::HttpUi,
}

impl Library {
    /// 从数据库加载四个模块文档；某键缺失时回退到该模块的默认内容。
    /// 读取失败（例如表结构不符合约定）返回带原因的错误文本。
    pub fn load(db: &Connection) -> Result<Self, String> {
        let commands_raw = storage::read_document(db, storage::KEY_COMMANDS)?;
        let credentials_raw = storage::read_document(db, storage::KEY_CREDENTIALS)?;
        let prompts_raw = storage::read_document(db, storage::KEY_PROMPTS)?;
        let http_raw = storage::read_document(db, storage::KEY_HTTP_COLLECTIONS)?;

        let commands = commands::CommandsState::load(commands_raw.as_deref())?;
        let credentials = credentials::CredentialsState::load(credentials_raw.as_deref())?;
        let prompts = prompts::PromptsState::load(prompts_raw.as_deref())?;
        let http = http::HttpState::load(http_raw.as_deref())?;

        Ok(Self {
            commands_ui: commands::CommandsUi::default(),
            commands,
            credentials_ui: credentials::CredentialsUi::default(),
            credentials,
            prompts_ui: prompts::PromptsUi::default(),
            prompts,
            http_ui: http::ui::HttpUi::default(),
            http,
        })
    }

    /// 测试专用加载入口：凭证状态注入隔离内存主密钥，不读取系统钥匙串或真实库。
    #[cfg(test)]
    pub(crate) fn load_with_key_provider(
        db: &Connection,
        provider: std::sync::Arc<dyn credentials::KeyProvider>,
    ) -> Result<Self, String> {
        let commands_raw = storage::read_document(db, storage::KEY_COMMANDS)?;
        let credentials_raw = storage::read_document(db, storage::KEY_CREDENTIALS)?;
        let prompts_raw = storage::read_document(db, storage::KEY_PROMPTS)?;
        let http_raw = storage::read_document(db, storage::KEY_HTTP_COLLECTIONS)?;

        Ok(Self {
            commands: commands::CommandsState::load(commands_raw.as_deref())?,
            commands_ui: commands::CommandsUi::default(),
            credentials: credentials::CredentialsState::load_with_key_provider(
                credentials_raw.as_deref(),
                provider,
            )?,
            credentials_ui: credentials::CredentialsUi::default(),
            prompts: prompts::PromptsState::load(prompts_raw.as_deref())?,
            prompts_ui: prompts::PromptsUi::default(),
            http: http::HttpState::load(http_raw.as_deref())?,
            http_ui: http::ui::HttpUi::default(),
        })
    }

    /// 宿主每帧调用，离开资料页也能保存请求结果。返回 true 时不应切换资料库。
    pub fn tick(&mut self, db: &Connection) -> bool {
        self.http.poll(&mut self.http_ui, db);
        self.http.runner.is_running()
    }

    /// 渲染指定页面主体。父级容器负责纵向滚动与约 760 的最小宽度。
    pub fn ui(&mut self, ui: &mut Ui<'_>, page: &str, db: &Connection) {
        match page {
            "commands" => {
                commands::render(ui, &mut self.commands, &mut self.commands_ui, db);
            }
            "credentials" => {
                credentials::render(ui, &mut self.credentials, &mut self.credentials_ui, db);
            }
            "prompts" => {
                prompts::render(ui, &mut self.prompts, &mut self.prompts_ui, db);
            }
            "http" => {
                http::ui::render(ui, &mut self.http, &mut self.http_ui, db);
            }
            other => {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.text("未识别的资料库页面").muted();
                    ui.text(format!(
                        "page = {other}（支持 commands / credentials / prompts / http）"
                    ))
                    .text_sm()
                    .muted();
                });
            }
        }
    }

    /// 返回当前选中条目的 AI 复核草稿；没有选中条目或页面未知时返回 `None`。
    /// 凭证与 HTTP 草稿已做脱敏，绝不包含明文密码、token 或敏感请求头值。
    pub fn review(&self, page: &str) -> Option<String> {
        match page {
            "commands" => self
                .commands_ui
                .selected_id
                .as_deref()
                .and_then(|id| self.commands.review(id)),
            "credentials" => self
                .credentials_ui
                .selected_id
                .as_deref()
                .and_then(|id| self.credentials.review(id)),
            "prompts" => self
                .prompts_ui
                .selected_id
                .as_deref()
                .and_then(|id| self.prompts.review(id)),
            "http" => self
                .http_ui
                .selected_request
                .as_deref()
                .and_then(|id| self.http.review(id)),
            _ => None,
        }
    }

    /// 跨模块搜索，返回 `(page, id, title)`；`query` 为空时返回全部条目。
    /// 凭证搜索不匹配密码字段，避免通过搜索探测密码。
    pub fn search(&self, query: &str) -> Vec<(String, String, String)> {
        let query_lower = query.trim().to_lowercase();
        let mut results = self.commands.search(&query_lower);
        results.extend(self.credentials.search(&query_lower));
        results.extend(self.prompts.search(&query_lower));
        results.extend(self.http.search(&query_lower));
        results
    }

    /// 从搜索/导航跳转到指定页面并定位条目：切换到对应分组并载入编辑面板。
    pub fn open(&mut self, page: &str, id: &str) {
        match page {
            "commands" => self.commands_ui.load_draft(&self.commands, id),
            "credentials" => self.credentials_ui.load_draft(&self.credentials, id),
            "prompts" => self.prompts_ui.load_draft(&self.prompts, id),
            "http" if self.http.find_request(id).is_some() => {
                self.http_ui.load_request_draft(&self.http, id);
            }
            "http" => self.http_ui.load_environment_draft(&self.http, id),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().expect("open memory db");
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .expect("create table");
        db
    }

    /// 写入四个模块的样例文档；凭证使用 plain 旧格式，避免测试触发真实钥匙串访问。
    fn seed(db: &Connection) {
        let timestamp = "2026-01-01T00:00:00Z";
        storage::write_document(
            db,
            storage::KEY_COMMANDS,
            &json!({
                "version": 1,
                "updatedAt": timestamp,
                "tabs": [{"id": "default", "name": "默认分组", "order": 0, "createdAt": timestamp, "updatedAt": timestamp}],
                "commands": [{
                    "id": "cmd1", "title": "部署检查", "description": "发布前检查", "lines": ["docker ps"],
                    "tabId": "default", "tags": ["运维"], "order": 0, "createdAt": timestamp, "updatedAt": timestamp
                }]
            }),
        )
        .unwrap();
        storage::write_document(
            db,
            storage::KEY_CREDENTIALS,
            &json!({
                "version": 1,
                "updatedAt": timestamp,
                "secretEncoding": "plain",
                "credentials": [{
                    "id": "cred1", "service": "测试服务", "url": "https://example.com",
                    "account": "alice", "passwordSecret": "plain-secret", "passwordEncoding": "plain",
                    "extra": [], "order": 0, "createdAt": timestamp, "updatedAt": timestamp
                }]
            }),
        )
        .unwrap();
        storage::write_document(
            db,
            storage::KEY_PROMPTS,
            &json!({
                "version": 1,
                "updatedAt": timestamp,
                "categories": [{"id": "cat1", "name": "自定义", "icon": "📌", "order": 0, "createdAt": timestamp, "updatedAt": timestamp}],
                "templates": [{
                    "id": "tpl1", "title": "问候模板", "content": "你好 {{name:世界}}",
                    "categoryId": "cat1", "description": "示例", "tags": ["示例"], "variables": [],
                    "isFavorite": false, "isSystem": false, "usageCount": 0, "order": 0,
                    "createdAt": timestamp, "updatedAt": timestamp
                }]
            }),
        )
        .unwrap();
        storage::write_document(
            db,
            storage::KEY_HTTP_COLLECTIONS,
            &json!({
                "version": 1,
                "updatedAt": timestamp,
                "collections": [{"id": "default", "name": "默认集合", "description": "", "order": 0, "createdAt": timestamp, "updatedAt": timestamp}],
                "requests": [{
                    "id": "req1", "collectionId": "default", "name": "示例请求", "method": "GET",
                    "url": "https://example.com/api", "description": "示例",
                    "headers": [{"id": "h1", "key": "Authorization", "value": "Bearer http-secret", "enabled": true, "description": ""}],
                    "params": [], "body": {"type": "none", "content": ""}, "auth": {"type": "bearer", "token": "http-secret"},
                    "tags": ["示例"], "order": 0, "createdAt": timestamp, "updatedAt": timestamp
                }],
                "environments": [{"id": "env1", "name": "测试环境", "variables": [{"id": "v1", "key": "baseUrl", "value": "https://example.com", "enabled": true, "description": ""}], "order": 0, "createdAt": timestamp, "updatedAt": timestamp}],
                "history": []
            }),
        )
        .unwrap();
    }

    #[test]
    fn load_missing_rows_uses_module_defaults() {
        let db = memory_db();
        let library = Library::load(&db).expect("empty db should load defaults");
        assert!(library.review("commands").is_none());
        assert!(library.review("credentials").is_none());
        assert!(library.review("prompts").is_none());
        assert!(library.review("http").is_none());
        // 只有 Prompt 有 10 个内置默认模板。
        let results = library.search("");
        assert_eq!(results.len(), 10);
        assert!(results.iter().all(|(page, _, _)| page == "prompts"));
    }

    #[test]
    fn load_reports_expected_table_schema_when_table_missing() {
        let db = Connection::open_in_memory().expect("open memory db");
        let error = Library::load(&db).err().expect("should fail");
        assert!(error.contains("app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)"));
    }

    #[test]
    fn http_search_opens_environment_without_switching_execution_target() {
        let db = memory_db();
        seed(&db);
        let mut library = Library::load(&db).unwrap();
        let hits = library.search("baseUrl");
        assert_eq!(hits.len(), 1);
        let (page, id, title) = &hits[0];
        assert_eq!(title, "环境：测试环境");
        library.open(page, id);
        assert!(library.http_ui.editing_environment);
        assert_eq!(library.http_ui.environment_draft.id.as_deref(), Some("env1"));
        assert!(library.http_ui.selected_environment.is_empty());
        assert!(library.search("example.com").iter().all(|(_, id, _)| id != "env1"));
        assert_eq!(library.search("测试环境"), hits);
    }

    #[test]
    fn search_open_and_review_cover_all_modules_without_leaking_secrets() {
        let db = memory_db();
        seed(&db);
        let mut library = Library::load(&db).expect("load seeded library");

        let found = library.search("部署");
        assert_eq!(
            found,
            vec![("commands".to_string(), "cmd1".to_string(), "部署检查".to_string())]
        );
        let services = library.search("测试服务");
        assert_eq!(services[0].0, "credentials");
        // 密码字段不参与搜索。
        assert!(library.search("plain-secret").is_empty());
        // token 也不参与 HTTP 搜索。
        assert!(library.search("http-secret").is_empty());
        assert_eq!(library.search("").len(), 4);

        library.open("commands", "cmd1");
        let commands_review = library.review("commands").expect("commands review");
        assert!(commands_review.contains("部署检查"));
        assert!(commands_review.contains("docker ps"));

        library.open("credentials", "cred1");
        let credentials_review = library.review("credentials").expect("credentials review");
        assert!(credentials_review.contains("测试服务"));
        assert!(!credentials_review.contains("plain-secret"));
        assert!(credentials_review.contains("已隐藏"));

        library.open("prompts", "tpl1");
        let prompts_review = library.review("prompts").expect("prompts review");
        assert!(prompts_review.contains("问候模板"));
        assert!(prompts_review.contains("name"));

        library.open("http", "req1");
        let http_review = library.review("http").expect("http review");
        assert!(http_review.contains("示例请求"));
        assert!(!http_review.contains("http-secret"));
        assert!(http_review.contains("***REDACTED***"));

        assert!(library.review("unknown").is_none());
        library.open("unknown", "whatever");
    }

    #[test]
    fn import_credentials_rejects_invalid_shape_before_keychain_access() {
        let db = memory_db();
        let error = import_credentials(&db, "{\"credentials\":\"oops\"}").unwrap_err();
        assert!(error.contains("缺少 credentials 数组"));
        assert!(!error.contains("oops"));
        assert_eq!(
            storage::read_document(&db, storage::KEY_CREDENTIALS).unwrap(),
            None
        );
    }

    #[test]
    fn ui_renders_all_pages_offscreen_without_panicking() {
        for page in ["commands", "credentials", "prompts", "http", "unknown"] {
            let rendered = std::rc::Rc::new(std::cell::Cell::new(false));
            let rendered_flag = rendered.clone();
            cpui::doctest::show(move |ui| {
                let db = memory_db();
                seed(&db);
                let mut library = Library::load(&db).expect("load library");
                library.ui(ui, page, &db);
                rendered_flag.set(true);
            });
            assert!(rendered.get());
        }
    }
}
