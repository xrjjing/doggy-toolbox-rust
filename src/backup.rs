mod legacy;
use crate::{desktop::Desktop, store};
use cpui::Ui;
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use std::{fs, io::Write, path::Path};

const KEYS: &[&str] = &[
    "commands",
    "credentials",
    "prompts",
    "httpCollections",
    "aiSettings",
    "aiChatSessions",
    "desktop",
    "ledger",
    "tasks",
];
fn export(db: &Connection, path: &Path) -> Result<(), String> {
    let mut data = Map::new();
    for &key in KEYS {
        if let Some(doc) = store::get::<Option<Value>>(db, key)? {
            data.insert(key.into(), doc);
        }
    }
    if data.is_empty() {
        return Err("尚无已保存的数据".into());
    }
    let doc = json!({"app":"doggy-toolbox-rust","version":"1.0","exportedAt":chrono::Utc::now().to_rfc3339(),"data":data});
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("无法新建备份文件：{e}"))?;
    file.write_all(doc.to_string().as_bytes())
        .and_then(|_| file.sync_all())
        .map_err(|e| e.to_string())
}

/// 外部文件仅接受已知字段。Web 版明文密码必须走凭证页导入，在入库前加密。
fn parse(raw: &str) -> Result<Map<String, Value>, String> {
    let doc: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let web = doc["app"] == "doggy-toolbox-web";
    if (!web && doc["app"] != "doggy-toolbox-rust") || doc["version"] != "1.0" {
        return Err("不支持的备份格式".into());
    }
    let mut data = doc["data"].as_object().ok_or("缺少 data")?.clone();
    if web {
        data.retain(|k, _| matches!(k.as_str(), "commands" | "prompts" | "httpCollections"));
    } else {
        // 旧 Rust 备份可能带 nodes，读取时丢弃；其余模块仍按已知字段严格校验。
        data.remove("nodes");
    }
    if data.is_empty() {
        return Err("没有可恢复的模块".into());
    }
    for (key, value) in &data {
        if !KEYS.contains(&key.as_str()) || value.is_null() {
            return Err(format!("未知或空模块：{key}"));
        }
        let required: &[&str] = match key.as_str() {
            "commands" => &["tabs", "commands"],
            "credentials" => &["credentials"],
            "prompts" => &["categories", "templates"],
            "httpCollections" => &["collections", "requests", "environments", "history"],
            _ => &[],
        };
        if required.iter().any(|k| {
            !value[k].is_array()
                || value[k]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|item| !item.is_object())
        }) {
            return Err(format!("模块结构不完整：{key}"));
        }
        if key == "credentials"
            && value["credentials"].as_array().unwrap().iter().any(|c| {
                c["passwordEncoding"] != "aes-256-gcm-keychain-v1"
                    || c.get("password").is_some()
                    || !c["passwordSecret"].is_string()
            })
        {
            return Err("包含其他编码的密码，请使用凭证页单独导入".into());
        }
    }
    Ok(data)
}

// 在同一事务内试读全部模块，任一加载失败，原数据与当前界面均不变。
fn restore(db: &Connection, file: &Path, data: &Map<String, Value>) -> Result<Desktop, String> {
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    for (key, value) in data {
        // 只替换备份显式提供的键，旧备份缺失的账本、任务保留原值；忽略历史节点。
        if key == "nodes" {
            continue;
        }
        store::put(&tx, key, value)?;
    }
    let next = Desktop::load(&tx, file.to_owned())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(next)
}
#[derive(Default)]
pub struct Backup {
    path: String,
    notice: String,
    pending: Option<Map<String, Value>>,
    legacy: Option<legacy::Preview>,
}
impl Backup {
    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        db: &Connection,
        file: &Path,
        busy: bool,
    ) -> Option<Desktop> {
        ui.heading("本地资料库");
        // 分区一：当前数据库位置与备份保管说明。
        ui.column()
            .w_fill()
            .p(14)
            .gap(6)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.text("当前数据库").text_sm().font_semibold().muted();
                ui.text(file.display()).selectable().w_fill();
                ui.text("备份包含已保存的对话文字、账本和任务，不含本机对话图片、节点和音频文件。账本、HTTP 和对话可能含敏感信息。凭证密码需要原 Mac 的钥匙串。请妥善保管文件。")
                    .text_sm()
                    .muted()
                    .w_fill();
            });
        // 分区二：共享路径输入与路径约定提示。
        ui.column()
            .w_fill()
            .p(14)
            .gap(6)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.text("文件路径").text_sm().font_semibold().muted();
                if ui
                    .text_input(&mut self.path)
                    .placeholder("备份文件的完整路径，例如 /Users/me/Desktop/doggy.json")
                    .w_fill()
                    .changed()
                {
                    self.pending = None;
                    self.legacy = None;
                }
                ui.text("需填写完整路径，不支持 ~ 或相对路径。上方路径同时用于 JSON 备份与恢复；旧版 SQLite 可填写数据库文件或所在目录的完整路径，也可留空使用默认位置。")
                    .text_sm()
                    .muted()
                    .w_fill();
            });
        let path = Path::new(self.path.trim());
        // 分区三：JSON 备份与恢复；主操作为新建备份，预览恢复为次操作。
        ui.column()
            .w_fill()
            .p(14)
            .gap(8)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.text("JSON 备份与恢复").font_semibold();
                ui.row().w_fill().flex_wrap().gap(10).items_center().children(|ui| {
                    if ui.button("新建备份").primary().clicked() {
                        self.legacy = None;
                        self.pending = None;
                        self.notice = export(db, path)
                            .map(|_| "已备份，不会覆盖同名文件".into())
                            .unwrap_or_else(|e| e);
                    }
                    if ui.button("预览恢复").outline().clicked() {
                        self.legacy = None;
                        self.pending = None;
                        match fs::read_to_string(path)
                            .map_err(|e| e.to_string())
                            .and_then(|s| parse(&s))
                        {
                            Ok(data) => {
                                self.notice = format!(
                                    "以下模块将被替换：{}",
                                    data.keys().cloned().collect::<Vec<_>>().join("、")
                                );
                                self.pending = Some(data);
                            }
                            Err(e) => self.notice = e,
                        }
                    }
                });
                ui.text("新建备份不会覆盖同名文件；预览恢复先列出将被替换的模块，确认前不改动数据。Web 1.0 备份只恢复命令、提示词和 HTTP。旧版单项导入请到对应资料页。")
                    .text_sm()
                    .muted()
                    .w_fill();
            });
        // 分区四：旧版 SQLite 导入；路径留空默认读取 ~/.dog_toolbox。
        ui.column()
            .w_fill()
            .p(14)
            .gap(8)
            .bg_surface()
            .bordered()
            .rounded_lg()
            .children(|ui| {
                ui.text("旧版 SQLite 导入").font_semibold();
                ui.text("旧版 SQLite 路径留空读取 ~/.dog_toolbox/doggy_toolbox.db。不会导入节点、旧模型配置或界面偏好。")
                    .text_sm()
                    .muted()
                    .w_fill();
                if ui.button("预览旧版 SQLite").outline().clicked() {
                    self.pending = None;
                    self.legacy = None;
                    let source = if self.path.trim().is_empty() {
                        dirs::home_dir()
                            .map(|p| p.join(".dog_toolbox"))
                            .ok_or_else(|| "找不到用户目录".to_string())
                    } else {
                        Ok(path.to_owned())
                    };
                    match source.and_then(|p| legacy::Preview::open(&p)) {
                        Ok(preview) => {
                            self.notice = preview.summary();
                            self.legacy = Some(preview);
                        }
                        Err(e) => self.notice = e,
                    }
                }
            });
        // 预览与确认在同一弹窗中呈现，取消或按 Esc 后必须重新预览。
        let (title, warning, confirm) = if self.legacy.is_some() {
            ("旧库导入确认", "只导入空资料库，遇到已保存的同名模块将整体中止。请先保存编辑，凭证加密需访问钥匙串。", "确认导入旧库")
        } else if self.pending.is_some() {
            ("确认替换数据", "未保存的编辑会丢失，请先停止请求并备份现有数据。", "确认替换并重新载入")
        } else {
            if !self.notice.is_empty() {
                ui.text(&self.notice).w_fill();
            }
            return None;
        };
        let key = "backup-preview";
        if !ui.is_dialog_open(key) && !ui.dialog_dismissed(key) {
            ui.open_dialog(key);
        }
        let choice = ui.dialog(key).title(title).children(|ui| {
            ui.text(&self.notice).w_fill().font_semibold();
            ui.text(warning).text_sm().muted().w_fill();
            if busy {
                ui.text("请先结束 AI 和 HTTP 请求，再继续操作。").w_fill();
            }
            ui.row().w_fill().justify_end().gap(10).children(|ui| {
                let cancel = ui.button("取消").outline().clicked();
                let accept = ui.button(confirm).danger().disabled(busy).clicked();
                (cancel, accept)
            })
        });
        if ui.dialog_dismissed(key) || matches!(choice, Some((true, _))) {
            ui.close_dialog(key);
            self.pending = None;
            self.legacy = None;
            self.notice.clear();
        } else if !busy && matches!(choice, Some((_, true))) {
            ui.close_dialog(key);
            let result = if let Some(preview) = self.legacy.take() {
                preview.import(db, file)
            } else {
                restore(db, file, &self.pending.take()?)
            };
            match result {
                Ok(next) => return Some(next),
                Err(e) => self.notice = e,
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::accesskit::{Action, ActionRequest, Role, TreeId};
    use cpui::{App, Context, Offscreen, Theme};
    #[test]
    fn refuses_incomplete_backup() {
        for data in [
            json!({"commands":{}}),
            json!({"credentials":{"credentials":[{"password":"example"}]}}),
        ] {
            assert!(
                parse(&json!({"app":"doggy-toolbox-rust","version":"1.0","data":data}).to_string())
                    .is_err()
            );
        }
    }
    fn saved_nodes() -> Value {
        json!([{"link":"ss://example","name":"示例","tags":"保留"}])
    }
    #[test]
    fn new_backup_excludes_nodes() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "desktop", &json!({"theme":2})).unwrap();
        store::put(&db, "nodes", &saved_nodes()).unwrap();
        let path = std::env::temp_dir().join(format!(
            "doggy-backup-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        export(&db, &path).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(doc["data"]["nodes"].is_null());
        assert_eq!(doc["data"]["desktop"]["theme"], 2);
        let only_nodes = Connection::open_in_memory().unwrap();
        store::init(&only_nodes).unwrap();
        store::put(&only_nodes, "nodes", &saved_nodes()).unwrap();
        assert!(export(&only_nodes, &path).is_err());
    }
    #[test]
    fn legacy_rust_nodes_are_ignored() {
        let mixed = json!({"app":"doggy-toolbox-rust","version":"1.0","data":{
            "commands":{"tabs":[],"commands":[]},
            "nodes":saved_nodes()
        }});
        let data = parse(&mixed.to_string()).unwrap();
        assert!(!data.contains_key("nodes"));
        assert!(data.contains_key("commands"));
        let only_nodes = json!({"app":"doggy-toolbox-rust","version":"1.0","data":{"nodes":[]}});
        assert!(parse(&only_nodes.to_string()).is_err());
        let unknown =
            json!({"app":"doggy-toolbox-rust","version":"1.0","data":{"nodes":[],"unknown":{}}});
        assert!(parse(&unknown.to_string()).is_err());
    }
    #[test]
    fn restore_keeps_existing_nodes() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "desktop", &json!({"theme":3})).unwrap();
        store::put(&db, "nodes", &saved_nodes()).unwrap();
        let data = json!({"desktop":{"theme":1},"nodes":"旧备份节点"});
        restore(&db, Path::new(""), data.as_object().unwrap()).unwrap();
        assert_eq!(store::get::<Value>(&db, "desktop").unwrap()["theme"], 1);
        assert_eq!(store::get::<Value>(&db, "nodes").unwrap(), saved_nodes());
    }
    #[test]
    fn failed_restore_keeps_all_documents() {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "desktop", &json!({"theme":3})).unwrap();
        store::put(&db, "nodes", &saved_nodes()).unwrap();
        // desktop 结构非法，Desktop::load 失败触发整体回滚。
        let bad = json!({"commands":{"tabs":[],"commands":[]},"desktop":"invalid"});
        assert!(restore(&db, Path::new(""), bad.as_object().unwrap()).is_err());
        assert_eq!(store::get::<Value>(&db, "desktop").unwrap()["theme"], 3);
        assert!(store::get::<Value>(&db, "commands").unwrap().is_null());
        assert_eq!(store::get::<Value>(&db, "nodes").unwrap(), saved_nodes());
    }

    /// 测试宿主：用指定宽度包裹备份页，不启动原生窗口。
    struct TestApp {
        backup: Backup,
        db: Connection,
        path: std::path::PathBuf,
        width: f32,
    }
    impl App for TestApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let Self {
                backup,
                db,
                path,
                width,
            } = self;
            ui.column().w(*width).p(16).gap(12).children(|ui| {
                let _ = backup.ui(ui, db, path, false);
            });
        }
    }

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        db
    }

    #[test]
    fn ledger_and_tasks_roundtrip_preserves_modules_missing_in_old_backup() {
        let db = memory_db();
        let ledger = json!({"books":["日常生活","旅行"],"accounts":{"现金":{"kind":"现金","balance":1234,"credit_limit":0,"billing_day":0,"repayment_day":0}},"custom":[],"budgets":[],"records":[]});
        let tasks = json!({"last_id":7,"tasks":[],"categories":[],"settings":{"view":"List","work":25,"rest":5,"long_rest":15},"sessions":[],"clock":null,"unlocked":{}});
        store::put(&db,"ledger",&ledger).unwrap();
        store::put(&db,"tasks",&tasks).unwrap();
        // 本轮备份文件放系统临时目录，测试结束随 tempdir 自动清理，不往 target/verification 留产物。
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("isolated.json");
        export(&db,&path).unwrap();
        let saved = parse(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.len(),2);
        let target = memory_db();
        restore(&target,&path,&saved).unwrap();
        for app in ["doggy-toolbox-rust","doggy-toolbox-web"] {
            let old = json!({"app":app,"version":"1.0","data":{"commands":{"tabs":[],"commands":[]}}});
            restore(&target,&path,&parse(&old.to_string()).unwrap()).unwrap();
            assert_eq!(store::get::<Value>(&target,"ledger").unwrap(),ledger);
            assert_eq!(store::get::<Value>(&target,"tasks").unwrap(),tasks);
        }
        let mut invalid = saved;
        invalid.get_mut("ledger").unwrap()["accounts"]["现金"]["balance"] = json!(0);
        invalid.insert("tasks".into(),json!({}));
        assert!(restore(&target,&path,&invalid).is_err());
        assert_eq!(store::get::<Value>(&target,"ledger").unwrap(),ledger);
        assert_eq!(store::get::<Value>(&target,"tasks").unwrap(),tasks);
    }

    fn access_text(ctx: &Context) -> String {
        ctx.accessibility()
            .nodes
            .iter()
            .filter_map(|(_, node)| node.value().or_else(|| node.label()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn assert_nodes_fit(ctx: &Context, width: f32) {
        let overflow: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                let rect = node.bounds()?;
                let label = node
                    .value()
                    .or_else(|| node.label())
                    .unwrap_or_default()
                    .to_string();
                (rect.x0 < -1.5 || rect.x1 > width as f64 + 1.5)
                    .then(|| format!("{label:?} x={:.1}..{:.1}", rect.x0, rect.x1))
            })
            .collect();
        assert!(overflow.is_empty(), "窄宽 {width} 下控件越界：{overflow:#?}");
    }

    #[test]
    fn backup_sections_path_hint_and_confirm_fit_narrow_width_in_both_themes() {
        for theme in [Theme::light(), Theme::dark()] {
            let mut theme = theme;
            theme.motion = 0.0;
            let mut app = TestApp {
                backup: Backup::default(),
                db: memory_db(),
                path: "/Users/me/Desktop/doggy.json".into(),
                width: 480.0,
            };
            let mut target = Offscreen::new(480.0, 1400.0, 1.0).expect("创建离屏目标");
            let mut ctx = Context::new(theme);
            ctx.frame(&mut target, &mut app);
            ctx.frame(&mut target, &mut app);
            let text = access_text(&ctx);
            for expected in [
                "本地资料库",
                "当前数据库",
                "文件路径",
                "需填写完整路径，不支持 ~ 或相对路径",
                "JSON 备份与恢复",
                "新建备份",
                "预览恢复",
                "旧版 SQLite 导入",
                "~/.dog_toolbox/doggy_toolbox.db",
                "预览旧版 SQLite",
            ] {
                assert!(text.contains(expected), "备份区 {expected:?} 缺失：{text}");
            }
            assert_nodes_fit(&ctx, 480.0);
        }
    }

    #[test]
    fn pending_restore_shows_danger_confirmation_without_touching_database() {
        let mut theme = Theme::dark();
        theme.motion = 0.0;
        let data = json!({"commands":{"tabs":[],"commands":[]}});
        let mut app = TestApp {
            backup: Backup {
                path: "/tmp/doggy-test.json".into(),
                notice: "以下模块将被替换：commands".into(),
                pending: Some(data.as_object().unwrap().clone()),
                legacy: None,
            },
            db: memory_db(),
            path: "/tmp/doggy.db".into(),
            width: 480.0,
        };
        let mut target = Offscreen::new(480.0, 1400.0, 1.0).expect("创建离屏目标");
        let mut ctx = Context::new(theme);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let text = access_text(&ctx);
        for expected in [
            "确认替换数据",
            "未保存的编辑会丢失，请先停止请求并备份现有数据。",
            "确认替换并重新载入",
        ] {
            assert!(text.contains(expected), "恢复确认项 {expected:?} 缺失：{text}");
        }
        assert_nodes_fit(&ctx, 480.0);
        let cancel = ctx.accessibility().nodes.into_iter().find_map(|(id, n)| {
            (n.role() == Role::Button && n.label() == Some("取消")).then_some(id)
        }).expect("确认弹窗应提供取消入口");
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: cancel, data: None,
        }));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.backup.pending.is_none());
        assert!(!access_text(&ctx).contains("确认替换并重新载入"));
        // 仅渲染确认界面不改动数据库。
        assert!(app.db.query_row(
            "SELECT count(*) FROM app_documents WHERE module_key='commands'",
            [],
            |row| row.get::<_, i64>(0)
        ).unwrap() == 0);
    }

    #[test]
    fn clicking_preview_restore_on_missing_file_reports_error() {
        let mut theme = Theme::light();
        theme.motion = 0.0;
        // 唯一且未创建的临时路径，确保读取失败且不接触任何真实数据。
        let missing = std::env::temp_dir().join(format!(
            "doggy-missing-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut app = TestApp {
            backup: Backup {
                path: missing.to_string_lossy().into_owned(),
                ..Default::default()
            },
            db: memory_db(),
            path: "/nonexistent/doggy.db".into(),
            width: 480.0,
        };
        let mut target = Offscreen::new(480.0, 1400.0, 1.0).expect("创建离屏目标");
        let mut ctx = Context::new(theme);
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let id = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find_map(|(id, node)| {
                (node.role() == Role::Button && node.label() == Some("预览恢复")).then_some(id)
            })
            .expect("找到预览恢复按钮");
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        }));
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        assert!(app.backup.pending.is_none(), "读取失败不应进入待恢复状态");
        assert!(!app.backup.notice.is_empty(), "读取失败应显示错误提示");
    }
}
