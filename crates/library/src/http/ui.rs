//! HTTP 集合页面渲染与交互状态。

use cpui::Ui;
use rusqlite::Connection;

use crate::http::format;
use crate::http::{
    EnvironmentDraft, HTTP_METHODS, HttpExecutionHistoryRecord, HttpRequestRecord,
    HttpState, RequestDraft, format_kv_text,
};
use crate::ui_kit;
use crate::util::DEFAULT_COLLECTION_ID;

const IMPORT_FORMATS: [(&str, &str); 4] = [
    ("curl", "cURL 命令"),
    ("postman", "Postman JSON"),
    ("openapi", "OpenAPI JSON"),
    ("apifox", "Apifox JSON"),
];

const EXPORT_FORMATS: [(&str, &str); 11] = [
    ("curl", "cURL 命令"),
    ("httpie", "HTTPie 命令"),
    ("fetch", "Fetch 代码"),
    ("axios", "Axios 代码"),
    ("python", "Python requests"),
    ("node", "Node.js https"),
    ("php", "PHP cURL"),
    ("go", "Go net/http"),
    ("postman", "Postman JSON"),
    ("openapi", "OpenAPI JSON"),
    ("apifox", "Apifox JSON"),
];

/// HTTP 请求卡片的拖拽载荷，只有请求列表的落点会接收。
struct HttpRequestDrag(String);

/// HTTP 集合卡片的拖拽载荷，只有集合列表的落点会接收。
struct HttpCollectionDrag(String);

pub(crate) struct HttpUi {
    pub selected_collection: String,
    pub selected_request: Option<String>,
    pub selected_environment: String,
    pub editing_request: bool,
    pub request_draft: RequestDraft,
    pub editing_environment: bool,
    pub environment_draft: EnvironmentDraft,
    pub show_collection_form: bool,
    pub editing_collection_id: Option<String>,
    pub collection_name: String,
    pub collection_description: String,
    pub show_format: bool,
    pub import_format: String,
    pub export_format: String,
    pub format_input: String,
    pub format_output: String,
    pub selected_history: Option<String>,
    pub status: Option<(bool, String)>,
}

impl Default for HttpUi {
    fn default() -> Self {
        Self {
            selected_collection: DEFAULT_COLLECTION_ID.to_string(),
            selected_request: None,
            selected_environment: String::new(),
            editing_request: false,
            request_draft: RequestDraft {
                method: "GET".to_string(),
                body_type: "none".to_string(),
                auth_type: "none".to_string(),
                ..Default::default()
            },
            editing_environment: false,
            environment_draft: EnvironmentDraft::default(),
            show_collection_form: false,
            editing_collection_id: None,
            collection_name: String::new(),
            collection_description: String::new(),
            show_format: false,
            import_format: "curl".to_string(),
            export_format: "curl".to_string(),
            format_input: String::new(),
            format_output: String::new(),
            selected_history: None,
            status: None,
        }
    }
}

impl HttpUi {
    pub fn load_request_draft(&mut self, state: &HttpState, id: &str) {
        if let Some(request) = state.find_request(id) {
            self.selected_collection = request.collection_id.clone();
            self.selected_request = Some(request.id.clone());
            self.request_draft = RequestDraft {
                id: Some(request.id.clone()),
                collection_id: request.collection_id.clone(),
                name: request.name.clone(),
                method: request.method.clone(),
                url: request.url.clone(),
                description: request.description.clone(),
                headers_text: format_kv_text(&request.headers),
                params_text: format_kv_text(&request.params),
                body_type: request.body.kind.clone(),
                body_content: request.body.content.clone(),
                auth_type: request.auth.kind.clone(),
                auth_token: request.auth.token.clone(),
                auth_username: request.auth.username.clone(),
                auth_password: request.auth.password.clone(),
                tags: request.tags.join(", "),
            };
            self.editing_request = true;
        }
    }

    pub fn start_new_request(&mut self, collection_id: &str) {
        self.selected_request = None;
        self.request_draft = RequestDraft {
            id: None,
            collection_id: collection_id.to_string(),
            name: String::new(),
            method: "GET".to_string(),
            url: String::new(),
            description: String::new(),
            headers_text: String::new(),
            params_text: String::new(),
            body_type: "none".to_string(),
            body_content: String::new(),
            auth_type: "none".to_string(),
            auth_token: String::new(),
            auth_username: String::new(),
            auth_password: String::new(),
            tags: String::new(),
        };
        self.editing_request = true;
    }

    pub fn load_environment_draft(&mut self, state: &HttpState, id: &str) {
        if let Some(env) = state.find_environment(id) {
            // 从全局搜索打开编辑器时，不能顺带切换下一次请求的运行环境。
            self.environment_draft = EnvironmentDraft {
                id: Some(env.id.clone()),
                name: env.name.clone(),
                variables_text: format_kv_text(&env.variables),
            };
            self.editing_environment = true;
        }
    }
}

/// 写库失败只恢复操作前的文档，后台执行器和编辑草稿继续沿用。
fn persist_http(
    state: &mut HttpState,
    view: &mut HttpUi,
    db: &Connection,
    before: super::HttpCollectionDocument,
) -> bool {
    match state.save(db) {
        Ok(()) => true,
        Err(error) => {
            state.doc = before;
            view.status = Some((false, error));
            false
        }
    }
}

/// 应用集合拖拽顺序并落盘；保存失败时回滚内存顺序，避免界面顺序看似已保存（排序假成功）。
pub(super) fn reorder_collections_and_persist(
    state: &mut HttpState,
    view: &mut HttpUi,
    db: &Connection,
    source_id: &str,
    target_id: &str,
) -> bool {
    let before = state.doc.clone();
    state.reorder_collections(source_id, target_id) && persist_http(state, view, db, before)
}

fn history_result_label(record: &HttpExecutionHistoryRecord) -> String {
    if record.ok {
        format!("{} {}", record.status, record.status_text)
    } else if let Some(error) = &record.error_message {
        error.clone()
    } else {
        format!("{} {}", record.status, record.status_text)
    }
}

/// 渲染 HTTP 集合页面。父级提供纵向滚动容器，这里铺满宽度并顺序展示各功能区。
pub(crate) fn render(
    ui: &mut Ui<'_>,
    state: &mut HttpState,
    view: &mut HttpUi,
    db: &Connection,
) {
    if !state
        .doc
        .collections
        .iter()
        .any(|item| item.id == view.selected_collection)
    {
        view.selected_collection = DEFAULT_COLLECTION_ID.to_string();
    }
    if !view.selected_environment.is_empty()
        && !state
            .doc
            .environments
            .iter()
            .any(|item| item.id == view.selected_environment)
    {
        view.selected_environment.clear();
    }

    let mut environment_options: Vec<(String, String)> =
        vec![(String::new(), "不使用环境".to_string())];
    for env in &state.doc.environments {
        environment_options.push((env.id.clone(), env.name.clone()));
    }
    let method_options: Vec<(String, String)> = HTTP_METHODS
        .iter()
        .map(|method| (method.to_string(), method.to_string()))
        .collect();
    let body_options: Vec<(String, String)> = vec![
        ("none".to_string(), "无请求体".to_string()),
        ("json".to_string(), "JSON".to_string()),
        ("text".to_string(), "纯文本".to_string()),
        ("form".to_string(), "表单".to_string()),
    ];
    let auth_options: Vec<(String, String)> = vec![
        ("none".to_string(), "无认证".to_string()),
        ("bearer".to_string(), "Bearer Token".to_string()),
        ("basic".to_string(), "Basic 认证".to_string()),
    ];
    let import_format_options: Vec<(String, String)> = IMPORT_FORMATS
        .iter()
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .collect();
    let export_format_options: Vec<(String, String)> = EXPORT_FORMATS
        .iter()
        .map(|(value, label)| (value.to_string(), label.to_string()))
        .collect();

    let request_count = state.doc.requests.len();
    let collection_count = state.doc.collections.len();
    let environment_count = state.doc.environments.len();
    let history_count = state.doc.history.len();
    let running = state.runner.is_running();
    let active_requests: Vec<HttpRequestRecord> = state
        .requests_in_collection(&view.selected_collection)
        .into_iter()
        .cloned()
        .collect();
    let selected_history = view
        .selected_history
        .as_deref()
        .and_then(|id| state.doc.history.iter().find(|item| item.id == id))
        .cloned();
    let history_view: Vec<HttpExecutionHistoryRecord> =
        state.doc.history.iter().take(20).cloned().collect();

    ui.column().w_fill().gap(12).children(|ui| {
        // 宿主 header 已显示「HTTP 集合」标题，页面只保留摘要与主次操作。
        ui_kit::toolbar(ui).children(|ui| {
            ui.badge(format!(
                "{request_count} 个请求 / {collection_count} 个集合 / {environment_count} 个环境 / {history_count} 条历史"
            ));
            ui.spacer();
            let collection_id = view.selected_collection.clone();
            if ui.button("新建请求").primary().clicked() {
                view.start_new_request(&collection_id);
            }
            let can_batch = !running && !active_requests.is_empty();
            if ui
                .button(if running {
                    "后台执行中…"
                } else {
                    "批量执行当前集合"
                })
                .outline()
                .disabled(!can_batch)
                .clicked()
            {
                let environment = if view.selected_environment.is_empty() {
                    None
                } else {
                    state.selected_environment(&view.selected_environment)
                };
                let requests = active_requests.clone();
                if state
                    .runner
                    .start_batch(ui.waker(), requests, environment, None)
                {
                    view.status = Some((true, "已提交批量执行到后台线程…".to_string()));
                } else {
                    view.status = Some((false, "已有后台任务在执行".to_string()));
                }
            }
            if ui.button("集合信息").outline().clicked() && !view.show_collection_form {
                view.show_collection_form = true;
                if let Some(collection) = state.find_collection(&view.selected_collection) {
                    view.editing_collection_id = Some(collection.id.clone());
                    view.collection_name = collection.name.clone();
                    view.collection_description = collection.description.clone();
                }
            }
            if ui.button("新建集合").outline().clicked() {
                view.show_collection_form = true;
                view.editing_collection_id = None;
                view.collection_name.clear();
                view.collection_description.clear();
            }
            if ui.button("格式转换/导入导出").outline().clicked() {
                view.show_format = !view.show_format;
            }
        });

        if let Some((ok, message)) = view.status.clone() {
            if ok {
                ui.alert(message).success();
            } else {
                ui.alert(message).danger();
            }
        }

        ui.text("仅支持 http:// 与 https://；单次响应最多读取 4 MiB，历史响应体保留 10 万字符，超时 1~120 秒。搜索与复核草稿会脱敏认证信息。")
            .text_sm()
            .muted();

        let mut collection_drop: Option<(String, String)> = None;
        ui_kit::panel(ui).children(|ui| {
            ui.text("请求集合").font_semibold().tooltip("点击切换，拖动调整顺序");
            ui.row().w_fill().flex_wrap().gap(8).children(|ui| {
                for collection in &state.doc.collections {
                    let request_total = state
                        .doc
                        .requests
                        .iter()
                        .filter(|request| request.collection_id == collection.id)
                        .count();
                    let selected = view.selected_collection == collection.id;
                    let (_, card) = ui.key(format!("http-collection-{}", collection.id), |ui| {
                        ui_kit::chip_card(ui, selected).children_with_response(|ui| {
                            ui.text(&collection.name).font_semibold();
                            ui.row().gap(4).items_center().children(|ui| {
                                ui.text(format!("{request_total} 个请求")).text_sm().muted();
                                if selected {
                                    ui_kit::selected_badge(ui);
                                }
                            });
                        })
                    });
                    let dragging = ui.drag_source(&card, || HttpCollectionDrag(collection.id.clone()));
                    let (hovered, dropped) = {
                        let mut target = ui.drop_target::<HttpCollectionDrag>(&card);
                        (target.hovered(), target.drop())
                    };
                    if dragging || hovered {
                        ui.set_cursor(cpui::CursorIcon::Grabbing);
                    }
                    if let Some(HttpCollectionDrag(source_id)) = dropped {
                        collection_drop = Some((source_id, collection.id.clone()));
                    }
                    if card.clicked() && !dragging {
                        view.selected_collection = collection.id.clone();
                    }
                }
            });
        });
        if let Some((source_id, target_id)) = collection_drop
            && reorder_collections_and_persist(state, view, db, &source_id, &target_id)
        {
            view.status = Some((true, "已调整集合顺序".to_string()));
        }

        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.text("运行环境").text_sm().font_semibold();
            ui.select(&mut view.selected_environment, &environment_options).w(200);
            if ui.button("新建环境").small().clicked() {
                view.editing_environment = true;
                view.environment_draft = EnvironmentDraft::default();
            }
            if !view.selected_environment.is_empty()
                && ui.button("编辑环境").small().clicked()
            {
                let env_id = view.selected_environment.clone();
                view.load_environment_draft(state, &env_id);
            }
            if !view.selected_environment.is_empty()
                && ui_kit::confirm(ui, &view.selected_environment, "删除环境", "此环境和其中的变量将无法恢复。")
            {
                let env_id = view.selected_environment.clone();
                let before = state.doc.clone();
                if state.delete_environment(&env_id) {
                    if persist_http(state, view, db, before) {
                        view.selected_environment.clear();
                        view.status = Some((true, "已删除环境".to_string()));
                    }
                }
            }
        });

        if view.show_collection_form {
            let mut save = false;
            let mut cancel = false;
            ui_kit::panel(ui).children(|ui| {
                ui.text(if view.editing_collection_id.is_some() {
                    "编辑集合"
                } else {
                    "新建集合"
                })
                .font_semibold();
                ui.text_input(&mut view.collection_name).placeholder("集合名称");
                ui.text_input(&mut view.collection_description)
                    .placeholder("集合说明（可选）");
                ui.row().gap(8).children(|ui| {
                    if ui.button("保存集合").primary().clicked() {
                        save = true;
                    }
                    if ui.button("取消").outline().clicked() {
                        cancel = true;
                    }
                });
            });
            if save {
                let id = view.editing_collection_id.clone();
                let name = view.collection_name.clone();
                let description = view.collection_description.clone();
                let before = state.doc.clone();
                match state.save_collection(id.as_deref(), &name, &description) {
                    Ok(saved_id) => {
                        if persist_http(state, view, db, before) {
                            view.selected_collection = saved_id;
                            view.show_collection_form = false;
                            view.status = Some((true, "已保存集合".to_string()));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if cancel {
                view.show_collection_form = false;
            }
        }

        if view.editing_environment {
            let mut save = false;
            let mut cancel = false;
            ui_kit::panel(ui).children(|ui| {
                ui.text(if view.environment_draft.id.is_some() {
                    "编辑环境变量"
                } else {
                    "新建环境变量"
                })
                .font_semibold();
                ui.text_input(&mut view.environment_draft.name).placeholder("环境名称");
                ui.text("变量（每行 `key: value`，`# ` 前缀表示禁用）")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.environment_draft.variables_text)
                    .multiline(4)
                    .mono()
                    .placeholder("base_url: https://api.example.com\ntoken: your-token");
                ui.row().gap(8).children(|ui| {
                    if ui.button("保存环境").primary().clicked() {
                        save = true;
                    }
                    if ui.button("取消").outline().clicked() {
                        cancel = true;
                    }
                });
            });
            if save {
                let draft = view.environment_draft.clone();
                let before = state.doc.clone();
                match state.save_environment_draft(&draft) {
                    Ok(saved_id) => {
                        if persist_http(state, view, db, before) {
                            if draft.id.is_none() {
                                view.selected_environment = saved_id;
                            }
                            view.editing_environment = false;
                            view.status = Some((true, "已保存环境".to_string()));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if cancel {
                view.editing_environment = false;
            }
        }

        if view.show_format {
            let mut do_import = false;
            let mut do_export = false;
            ui_kit::panel(ui).children(|ui| {
                ui.text("格式转换 / 批量导入导出").font_semibold();
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("导入格式").text_sm().muted();
                    ui.select(&mut view.import_format, &import_format_options).w(180);
                    if ui.button("导入到当前集合").primary().clicked() {
                        do_import = true;
                    }
                });
                ui.textarea(&mut view.format_input)
                    .multiline(5)
                    .mono()
                    .placeholder("粘贴 cURL 命令，或 Postman / OpenAPI / Apifox JSON");
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("导出格式").text_sm().muted();
                    ui.select(&mut view.export_format, &export_format_options).w(180);
                    if ui.button("导出当前集合/请求").clicked() {
                        do_export = true;
                    }
                    if ui.button("复制导出结果").clicked() && !view.format_output.is_empty() {
                        ui.copy_text(view.format_output.clone());
                    }
                });
                if !view.format_output.is_empty() {
                    ui.textarea(&mut view.format_output)
                        .multiline(6)
                        .mono()
                        .read_only();
                }
            });
            if do_import {
                let collection_id = view.selected_collection.clone();
                let input = view.format_input.clone();
                let parsed = match view.import_format.as_str() {
                    "curl" => format::parse_curl(&input).map(|item| vec![item]),
                    "postman" => format::parse_postman(&input),
                    "openapi" => format::parse_openapi(&input),
                    "apifox" => format::parse_apifox(&input),
                    other => Err(format!("不支持的导入格式：{other}")),
                };
                match parsed {
                    Ok(items) => {
                        let before = state.doc.clone();
                        let count = state.add_requests(&collection_id, &items);
                        if persist_http(state, view, db, before) {
                            view.status = Some((true, format!("已导入 {count} 个请求到当前集合")));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if do_export {
                let requests: Vec<HttpRequestRecord> = active_requests.clone();
                let collection = state
                    .find_collection(&view.selected_collection)
                    .cloned()
                    .unwrap_or_else(|| crate::http::HttpCollection {
                        id: DEFAULT_COLLECTION_ID.to_string(),
                        name: "默认集合".to_string(),
                        ..Default::default()
                    });
                let target_request = view
                    .selected_request
                    .as_deref()
                    .and_then(|id| requests.iter().find(|item| item.id == id))
                    .or_else(|| requests.first());
                let result = match view.export_format.as_str() {
                    "curl" => target_request
                        .map(|request| format::export_request_as_curl(request))
                        .ok_or_else(|| "当前集合没有可导出的请求".to_string()),
                    "httpie" => target_request
                        .map(|request| format::export_request_as_httpie(request))
                        .ok_or_else(|| "当前集合没有可导出的请求".to_string()),
                    language @ ("fetch" | "axios" | "python" | "node" | "php" | "go") => {
                        target_request
                            .map(|request| {
                                format::export_request_as_code_snippet(request, language)
                            })
                            .unwrap_or_else(|| Err("当前集合没有可导出的请求".to_string()))
                    }
                    "postman" => format::export_collection_as_postman(&collection, &requests),
                    "openapi" => format::export_collection_as_openapi(&collection, &requests),
                    "apifox" => format::export_collection_as_apifox(&collection, &requests),
                    other => Err(format!("不支持的导出格式：{other}")),
                };
                match result {
                    Ok(text) => {
                        view.format_output = text;
                        view.status = Some((true, "已生成导出内容".to_string()));
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
        }

        let mut edit_request_id: Option<String> = None;
        let mut delete_request_id: Option<String> = None;
        let mut execute_request_id: Option<String> = None;
        let mut request_drop: Option<(String, String)> = None;
        ui.column().w_fill().gap(8).children(|ui| {
            if active_requests.is_empty() {
                ui_kit::empty_state(
                    ui,
                    "当前集合还没有请求",
                    "点击「新建请求」录入，或用「格式转换/导入导出」粘贴已有定义。",
                );
            } else {
                ui.text("拖拽请求卡片到同集合的另一条请求上可调整顺序，松手后立即保存。")
                    .text_sm()
                    .muted();
            }
            for request in &active_requests {
                let selected = view.selected_request.as_deref() == Some(request.id.as_str());
                let (_, card) = ui.key(&request.id, |ui| {
                    ui_kit::item_card(ui, selected).children_with_response(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui_kit::method_badge(ui, &request.method);
                            ui.text(&request.name).font_semibold();
                            if selected {
                                ui_kit::selected_badge(ui);
                            }
                            for tag in &request.tags {
                                ui_kit::tag(ui, tag.clone());
                            }
                            ui.spacer();
                            if ui
                                .button("执行")
                                .small()
                                .primary()
                                .disabled(running)
                                .clicked()
                            {
                                execute_request_id = Some(request.id.clone());
                            }
                            if ui.button("编辑").small().clicked() {
                                edit_request_id = Some(request.id.clone());
                            }
                            if ui_kit::confirm(ui, &request.id, "删除", "该请求和对应的执行历史都将无法恢复。") {
                                delete_request_id = Some(request.id.clone());
                            }
                        });
                        ui.text(&request.url).text_sm().mono().muted();
                        if !request.description.is_empty() {
                            ui.text(&request.description).text_sm();
                        }
                    })
                });
                let dragging = ui.drag_source(&card, || HttpRequestDrag(request.id.clone()));
                let (hovered, dropped) = {
                    let mut target = ui.drop_target::<HttpRequestDrag>(&card);
                    (target.hovered(), target.drop())
                };
                if dragging || hovered {
                    ui.set_cursor(cpui::CursorIcon::Grabbing);
                }
                if let Some(HttpRequestDrag(source_id)) = dropped {
                    request_drop = Some((source_id, request.id.clone()));
                }
            }
        });

        if let Some((source_id, target_id)) = request_drop {
            let collection_id = view.selected_collection.clone();
            let before = state.doc.clone();
            if state.reorder_requests(&collection_id, &source_id, &target_id)
                && persist_http(state, view, db, before)
            {
                view.status = Some((true, "已调整请求顺序".to_string()));
            }
        }
        if let Some(id) = execute_request_id {
            if let Some(request) = state.find_request(&id).cloned() {
                let environment = if view.selected_environment.is_empty() {
                    None
                } else {
                    state.selected_environment(&view.selected_environment)
                };
                if state
                    .runner
                    .start_single(ui.waker(), request, environment, None)
                {
                    view.selected_request = Some(id);
                    view.status = Some((true, "已提交单次执行到后台线程…".to_string()));
                } else {
                    view.status = Some((false, "已有后台任务在执行".to_string()));
                }
            }
        }
        if let Some(id) = edit_request_id {
            view.load_request_draft(state, &id);
        }
        if let Some(id) = delete_request_id {
            let before = state.doc.clone();
            if state.delete_request(&id) {
                if persist_http(state, view, db, before) {
                    if view.request_draft.id.as_deref() == Some(id.as_str()) {
                        view.editing_request = false;
                        view.selected_request = None;
                    }
                    view.status = Some((true, "已删除请求及其历史".to_string()));
                }
            }
        }

        if view.editing_request {
            let mut save = false;
            let mut cancel = false;
            ui_kit::panel(ui).children(|ui| {
                ui.text(if view.request_draft.id.is_some() {
                    "编辑请求"
                } else {
                    "新建请求"
                })
                .font_semibold();
                ui.text("名称").text_sm().muted();
                ui.text_input(&mut view.request_draft.name).placeholder("请求名称");
                ui.row().w_fill().gap(8).children(|ui| {
                    ui.select(&mut view.request_draft.method, &method_options).w(140);
                    ui.text_input(&mut view.request_draft.url)
                        .placeholder("https://api.example.com/users/{{id}}");
                });
                ui.text("说明").text_sm().muted();
                ui.text_input(&mut view.request_draft.description).placeholder("可选说明");
                ui.text("标签（逗号分隔）").text_sm().muted();
                ui.text_input(&mut view.request_draft.tags).placeholder("例如：冒烟, 用户");
                ui.text("查询参数（每行 `key: value`，`# ` 前缀表示禁用）")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.request_draft.params_text)
                    .multiline(3)
                    .mono()
                    .placeholder("page: 1");
                ui.text("请求头（每行 `key: value`，`# ` 前缀表示禁用）")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.request_draft.headers_text)
                    .multiline(3)
                    .mono()
                    .placeholder("Accept: application/json");
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.text("请求体类型").text_sm().muted();
                    ui.select(&mut view.request_draft.body_type, &body_options).w(160);
                    ui.text("认证方式").text_sm().muted();
                    ui.select(&mut view.request_draft.auth_type, &auth_options).w(170);
                });
                if view.request_draft.body_type != "none" {
                    ui.text("请求体内容").text_sm().muted();
                    ui.textarea(&mut view.request_draft.body_content)
                        .multiline(4)
                        .mono()
                        .placeholder("{\n  \"name\": \"{{name}}\"\n}");
                }
                match view.request_draft.auth_type.as_str() {
                    "bearer" => {
                        ui.text("Bearer Token（支持 {{变量}}）").text_sm().muted();
                        ui.text_input(&mut view.request_draft.auth_token)
                            .password()
                            .revealable()
                            .placeholder("token");
                    }
                    "basic" => {
                        ui.text("用户名 / 密码").text_sm().muted();
                        ui.row().w_fill().gap(8).children(|ui| {
                            ui.text_input(&mut view.request_draft.auth_username)
                                .placeholder("用户名");
                            ui.text_input(&mut view.request_draft.auth_password)
                                .password()
                                .revealable()
                                .placeholder("密码");
                        });
                    }
                    _ => {}
                }
                ui.row().gap(8).children(|ui| {
                    if ui.button("保存请求").primary().clicked() {
                        save = true;
                    }
                    if ui.button("取消").outline().clicked() {
                        cancel = true;
                    }
                });
            });
            if save {
                let draft = view.request_draft.clone();
                let before = state.doc.clone();
                match state.save_request_draft(&draft) {
                    Ok(saved_id) => {
                        if persist_http(state, view, db, before) {
                            view.selected_request = Some(saved_id.clone());
                            view.load_request_draft(state, &saved_id);
                            view.status = Some((true, "已保存请求".to_string()));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if cancel {
                view.editing_request = false;
            }
        }

        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.heading("执行历史");
            ui.badge(format!("{history_count} 条"));
            ui.spacer();
            if let Some(id) = view.selected_request.as_deref()
                && state.doc.history.iter().any(|record| record.request_id == id)
                && ui_kit::confirm(ui, id, "清空当前请求历史", "只清空此请求的执行历史，保留请求定义。")
            {
                let before = state.doc.clone();
                let removed = state.clear_history(Some(id));
                if removed > 0 && persist_http(state, view, db, before) {
                    view.status = Some((true, format!("已清空 {removed} 条历史")));
                    view.selected_history = None;
                }
            }
            if history_count > 0 && ui_kit::confirm(ui, "all", "清空全部历史", "全部集合的执行历史将无法恢复，保留请求定义。") {
                let before = state.doc.clone();
                let removed = state.clear_history(None);
                if removed > 0 && persist_http(state, view, db, before) {
                    view.status = Some((true, format!("已清空 {removed} 条历史")));
                    view.selected_history = None;
                }
            }
        });

        if history_view.is_empty() {
            ui_kit::empty_state(
                ui,
                "还没有执行历史",
                "点击请求卡片上的「执行」或「批量执行当前集合」，结果会记录在这里。",
            );
        } else if history_count > history_view.len() {
            ui.text(format!("仅展示最近 {} 条（共 {history_count} 条）", history_view.len()))
                .text_sm()
                .muted();
        }

        let selected_history_id = view.selected_history.clone();
        ui.column().w_fill().gap(8).children(|ui| {
            for record in &history_view {
                let view_selected = selected_history_id.as_deref() == Some(record.id.as_str());
                ui.key(&record.id, |ui| {
                    ui_kit::item_card(ui, view_selected).children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui_kit::method_badge(ui, &record.method);
                            if record.ok {
                                ui.badge(format!("{} {}", record.status, record.status_text))
                                    .success();
                            } else {
                                ui.badge(format!("{} {}", record.status, record.status_text))
                                    .danger();
                            }
                            ui.text(&record.request_name).font_semibold();
                            ui.text(format!(
                                "{} ms · {} B{}",
                                record.duration_ms,
                                record.response_body_size_bytes,
                                if record.response_body_truncated {
                                    "（历史正文已截断）"
                                } else {
                                    ""
                                }
                            ))
                            .text_sm()
                            .muted();
                            ui.spacer();
                            if ui
                                .button(if view_selected { "收起" } else { "查看响应" })
                                .small()
                                .clicked()
                            {
                                view.selected_history = if view_selected {
                                    None
                                } else {
                                    Some(record.id.clone())
                                };
                            }
                        });
                        ui.text(format!("{}  {}", record.executed_at, record.url))
                            .text_sm()
                            .mono()
                            .muted();
                        if !record.ok {
                            ui.text(history_result_label(record)).text_sm();
                        }
                    });
                });
            }
        });

        if let Some(record) = selected_history {
            ui_kit::panel(ui).children(|ui| {
                ui.text(format!("响应详情：{} {}", record.method, record.url))
                    .font_semibold();
                if let Some(environment_name) = &record.environment_name {
                    ui.text(format!("环境：{environment_name}")).text_sm().muted();
                }
                if !record.resolved_request.unresolved_variables.is_empty() {
                    ui.alert(format!(
                        "以下变量未解析，已按原样请求：{}",
                        record.resolved_request.unresolved_variables.join(", ")
                    ))
                    .warning();
                }
                let headers_text: String = record
                    .response_headers
                    .iter()
                    .map(|header| format!("{}: {}", header.key, header.value))
                    .collect::<Vec<_>>()
                    .join("\n");
                if !headers_text.is_empty() {
                    ui.text("响应头").text_sm().muted();
                    let mut headers_text = headers_text;
                    ui.textarea(&mut headers_text).multiline(3).mono().read_only();
                }
                ui.text("响应体").text_sm().muted();
                let mut body_preview = if record.response_body.is_empty() {
                    if let Some(error) = &record.error_message {
                        format!("（请求失败：{error}）")
                    } else {
                        "（响应体为空）".to_string()
                    }
                } else {
                    let clipped: String = record.response_body.chars().take(4000).collect();
                    if record.response_body.chars().count() > 4000 {
                        format!("{clipped}\n…（仅展示前 4000 字符，历史保存上限 10 万字符）")
                    } else {
                        clipped
                    }
                };
                ui.textarea(&mut body_preview).multiline(8).mono().read_only();
            });
        }
    });
}

#[cfg(test)]
#[test]
fn persist_http_query_only_restores_history_and_keeps_runner() {
    use crate::storage;

    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
    )
    .unwrap();
    let mut state = HttpState::load(None).unwrap();
    state.doc.history.push(HttpExecutionHistoryRecord {
        id: "history-1".into(),
        ..Default::default()
    });
    state.save(&db).unwrap();
    db.execute_batch("PRAGMA query_only = ON").unwrap();
    let runner = state.runner.clone();
    let mut view = HttpUi::default();
    view.start_new_request(DEFAULT_COLLECTION_ID);
    view.request_draft.name = "未提交".into();
    let before = state.doc.clone();
    assert_eq!(state.clear_history(None), 1);
    assert!(!persist_http(&mut state, &mut view, &db, before));
    let raw = storage::read_document(&db, storage::KEY_HTTP_COLLECTIONS)
        .unwrap()
        .unwrap();
    assert!(raw.contains("history-1"));
    assert!(serde_json::to_string(&state.doc).unwrap() == raw);
    assert!(std::sync::Arc::ptr_eq(&state.runner.slot, &runner.slot));
    assert!(view.editing_request && view.request_draft.name == "未提交");
}
