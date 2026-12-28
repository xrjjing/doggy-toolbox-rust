//! HTTP 集合模块：集合、请求、环境变量、执行历史、变量解析与后台执行。
//!
//! 持久化文档键为 `httpCollections`，JSON 结构与 Web 版 `HttpCollectionService` 的
//! `StoredHttpCollectionState` 对齐：
//! `{ "version": 1, "updatedAt": "...", "collections": [...], "requests": [...], "environments": [...], "history": [...] }`。

pub(crate) mod exec;
pub(crate) mod format;
pub(crate) mod ui;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use cpui::Waker;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::storage;
use crate::util::*;

pub(crate) const HTTP_METHODS: [&str; 7] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
const MAX_HISTORY_PER_REQUEST: usize = 50;
const MAX_HISTORY_TOTAL: usize = 500;
const MAX_HISTORY_RESPONSE_BODY_CHARS: usize = 100_000;

fn default_true() -> bool {
    true
}

fn de_u16<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(de_u64(deserializer)?.min(u16::MAX as u64) as u16)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpKeyValue {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub key: String,
    #[serde(deserialize_with = "de_string")]
    pub value: String,
    #[serde(default = "default_true", deserialize_with = "de_bool")]
    pub enabled: bool,
    #[serde(deserialize_with = "de_string")]
    pub description: String,
}

impl Default for HttpKeyValue {
    fn default() -> Self {
        Self {
            id: String::new(),
            key: String::new(),
            value: String::new(),
            enabled: true,
            description: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpBody {
    #[serde(rename = "type", deserialize_with = "de_string")]
    pub kind: String,
    #[serde(deserialize_with = "de_string")]
    pub content: String,
}

impl Default for HttpBody {
    fn default() -> Self {
        Self {
            kind: "none".to_string(),
            content: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpAuth {
    #[serde(rename = "type", deserialize_with = "de_string")]
    pub kind: String,
    #[serde(deserialize_with = "de_string")]
    pub token: String,
    #[serde(deserialize_with = "de_string")]
    pub username: String,
    #[serde(deserialize_with = "de_string")]
    pub password: String,
}

impl Default for HttpAuth {
    fn default() -> Self {
        Self {
            kind: "none".to_string(),
            token: String::new(),
            username: String::new(),
            password: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpCollection {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub name: String,
    #[serde(deserialize_with = "de_string")]
    pub description: String,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for HttpCollection {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            description: String::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpRequestRecord {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub collection_id: String,
    #[serde(deserialize_with = "de_string")]
    pub name: String,
    #[serde(deserialize_with = "de_string")]
    pub method: String,
    #[serde(deserialize_with = "de_string")]
    pub url: String,
    #[serde(deserialize_with = "de_string")]
    pub description: String,
    pub headers: Vec<HttpKeyValue>,
    pub params: Vec<HttpKeyValue>,
    pub body: HttpBody,
    pub auth: HttpAuth,
    #[serde(deserialize_with = "de_string_vec")]
    pub tags: Vec<String>,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl HttpRequestRecord {
    // 导入器会用「方法 完整网址」命名，编辑网址后名称还可能保留旧查询串。
    fn public_labels(&self) -> (&str, &str) {
        let url = self.url.split(['?', '#']).next().unwrap_or_default();
        let authority = url.split_once("://").map_or(url, |(_, rest)| rest);
        let host = authority.split('/').next().unwrap_or_default();
        let path = host
            .rsplit_once('@')
            .map_or(url, |(user, _)| &authority[user.len() + 1..]);
        let generated = self.name.contains("://")
            || self.name == self.url
            || self.name.split_once(' ').is_some_and(|(method, value)| {
                HTTP_METHODS.contains(&method) && (value == self.url || value.contains(['?', '#']))
            });
        (if generated { path } else { &self.name }, path)
    }
}

impl Default for HttpRequestRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            collection_id: String::new(),
            name: String::new(),
            method: "GET".to_string(),
            url: String::new(),
            description: String::new(),
            headers: Vec::new(),
            params: Vec::new(),
            body: HttpBody::default(),
            auth: HttpAuth::default(),
            tags: Vec::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpEnvironment {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub name: String,
    pub variables: Vec<HttpKeyValue>,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for HttpEnvironment {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            variables: Vec::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// 解析后的请求头（key/value 对）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct HttpHeader {
    #[serde(deserialize_with = "de_string")]
    pub key: String,
    #[serde(deserialize_with = "de_string")]
    pub value: String,
}

impl Default for HttpHeader {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: String::new(),
        }
    }
}

/// 真正即将发出的请求快照；`unresolvedVariables` 记录未解析占位符。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpResolvedRequest {
    #[serde(deserialize_with = "de_string")]
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    #[serde(deserialize_with = "de_string")]
    pub method: String,
    #[serde(deserialize_with = "de_string")]
    pub url: String,
    pub headers: Vec<HttpHeader>,
    #[serde(deserialize_with = "de_string")]
    pub body_type: String,
    #[serde(deserialize_with = "de_string")]
    pub body: String,
    #[serde(deserialize_with = "de_string_vec")]
    pub unresolved_variables: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpExecuteRequestResult {
    #[serde(deserialize_with = "de_string")]
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    #[serde(deserialize_with = "de_string")]
    pub executed_at: String,
    #[serde(deserialize_with = "de_u64")]
    pub duration_ms: u64,
    #[serde(deserialize_with = "de_bool")]
    pub ok: bool,
    #[serde(deserialize_with = "de_u16")]
    pub status: u16,
    #[serde(deserialize_with = "de_string")]
    pub status_text: String,
    pub headers: Vec<HttpHeader>,
    #[serde(deserialize_with = "de_string")]
    pub body: String,
    #[serde(deserialize_with = "de_u64")]
    pub body_size_bytes: u64,
    pub resolved_request: HttpResolvedRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpExecutionHistoryRecord {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub request_id: String,
    #[serde(deserialize_with = "de_string")]
    pub request_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment_name: Option<String>,
    #[serde(deserialize_with = "de_string")]
    pub method: String,
    #[serde(deserialize_with = "de_string")]
    pub url: String,
    #[serde(deserialize_with = "de_string")]
    pub executed_at: String,
    #[serde(deserialize_with = "de_u64")]
    pub duration_ms: u64,
    #[serde(deserialize_with = "de_bool")]
    pub ok: bool,
    #[serde(deserialize_with = "de_u16")]
    pub status: u16,
    #[serde(deserialize_with = "de_string")]
    pub status_text: String,
    pub response_headers: Vec<HttpHeader>,
    #[serde(deserialize_with = "de_string")]
    pub response_body: String,
    #[serde(deserialize_with = "de_u64")]
    pub response_body_size_bytes: u64,
    #[serde(deserialize_with = "de_bool")]
    pub response_body_truncated: bool,
    pub resolved_request: HttpResolvedRequest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
}

impl Default for HttpExecutionHistoryRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            request_id: String::new(),
            request_name: String::new(),
            environment_id: None,
            environment_name: None,
            method: "GET".to_string(),
            url: String::new(),
            executed_at: String::new(),
            duration_ms: 0,
            ok: false,
            status: 0,
            status_text: String::new(),
            response_headers: Vec::new(),
            response_body: String::new(),
            response_body_size_bytes: 0,
            response_body_truncated: false,
            resolved_request: HttpResolvedRequest::default(),
            error_message: None,
        }
    }
}

/// 落盘文档。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct HttpCollectionDocument {
    pub version: u32,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
    pub collections: Vec<HttpCollection>,
    pub requests: Vec<HttpRequestRecord>,
    pub environments: Vec<HttpEnvironment>,
    pub history: Vec<HttpExecutionHistoryRecord>,
}

impl Default for HttpCollectionDocument {
    fn default() -> Self {
        Self {
            version: 1,
            updated_at: String::new(),
            collections: Vec::new(),
            requests: Vec::new(),
            environments: Vec::new(),
            history: Vec::new(),
        }
    }
}

/// 新建/导入请求时的中间结构（对应 Web 版 `HttpRequestSaveInput` 的核心字段）。
#[derive(Debug, Clone, Default)]
pub(crate) struct NewHttpRequest {
    pub name: String,
    pub method: String,
    pub url: String,
    pub description: String,
    pub headers: Vec<HttpKeyValue>,
    pub params: Vec<HttpKeyValue>,
    pub body: HttpBody,
    pub auth: HttpAuth,
    pub tags: Vec<String>,
}

/// 环境变量编辑草稿（variables 用 `key: value` 行文本）。
#[derive(Debug, Clone, Default)]
pub(crate) struct EnvironmentDraft {
    pub id: Option<String>,
    pub name: String,
    pub variables_text: String,
}

/// 请求编辑草稿（表单文本形态）。
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestDraft {
    pub id: Option<String>,
    pub collection_id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub description: String,
    pub headers_text: String,
    pub params_text: String,
    pub body_type: String,
    pub body_content: String,
    pub auth_type: String,
    pub auth_token: String,
    pub auth_username: String,
    pub auth_password: String,
    pub tags: String,
}

pub(crate) fn normalize_method(value: &str) -> String {
    let method = value.trim().to_ascii_uppercase();
    if HTTP_METHODS.contains(&method.as_str()) {
        method
    } else {
        "GET".to_string()
    }
}

fn normalize_kv(values: Vec<HttpKeyValue>) -> Vec<HttpKeyValue> {
    values
        .into_iter()
        .map(|item| HttpKeyValue {
            id: if item.id.is_empty() {
                new_id("kv")
            } else {
                item.id
            },
            key: sanitize_text(&item.key),
            value: sanitize_text(&item.value),
            enabled: item.enabled,
            description: sanitize_text(&item.description),
        })
        .filter(|item| !item.key.is_empty() || !item.value.is_empty())
        .collect()
}

fn normalize_body(body: HttpBody) -> HttpBody {
    HttpBody {
        kind: match body.kind.trim() {
            "json" | "text" | "form" => body.kind.trim().to_string(),
            _ => "none".to_string(),
        },
        content: sanitize_text(&body.content),
    }
}

fn normalize_auth(auth: HttpAuth) -> HttpAuth {
    HttpAuth {
        kind: match auth.kind.trim() {
            "bearer" | "basic" => auth.kind.trim().to_string(),
            _ => "none".to_string(),
        },
        token: sanitize_text(&auth.token),
        username: sanitize_text(&auth.username),
        password: sanitize_text(&auth.password),
    }
}

/// 解析 UI 里的 `key: value` 行文本为键值项。`# ` 前缀行标记为禁用项。
pub(crate) fn parse_kv_text(text: &str) -> Vec<HttpKeyValue> {
    let mut items = Vec::new();
    for raw_line in text.split('\n') {
        let line = sanitize_text(raw_line);
        if line.is_empty() {
            continue;
        }
        let (enabled, rest) = match line.strip_prefix("# ") {
            Some(rest) => (false, rest.trim()),
            None => (true, line.as_str()),
        };
        if rest.is_empty() {
            continue;
        }
        let (key, value) = match rest.split_once(':') {
            Some((key, value)) => (sanitize_text(key), sanitize_text(value)),
            None => (sanitize_text(rest), String::new()),
        };
        if key.is_empty() && value.is_empty() {
            continue;
        }
        items.push(HttpKeyValue {
            id: new_id("kv"),
            key,
            value,
            enabled,
            description: String::new(),
        });
    }
    items
}

/// 把键值项格式化为 `key: value` 行文本，禁用项加 `# ` 前缀。
pub(crate) fn format_kv_text(values: &[HttpKeyValue]) -> String {
    values
        .iter()
        .filter(|item| !item.key.trim().is_empty() || !item.value.trim().is_empty())
        .map(|item| {
            let line = format!("{}: {}", item.key.trim(), item.value.trim());
            if item.enabled {
                line
            } else {
                format!("# {line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_response_headers(values: Vec<HttpHeader>) -> Vec<HttpHeader> {
    values
        .into_iter()
        .map(|item| HttpHeader {
            key: sanitize_text(&item.key),
            value: sanitize_body(&item.value),
        })
        .filter(|item| !item.key.is_empty())
        .collect()
}

fn normalize_resolved_request(mut value: HttpResolvedRequest) -> HttpResolvedRequest {
    value.request_id = sanitize_text(&value.request_id);
    value.environment_id = value
        .environment_id
        .map(|id| sanitize_text(&id))
        .filter(|id| !id.is_empty());
    value.method = normalize_method(&value.method);
    value.url = sanitize_text(&value.url);
    value.headers = normalize_response_headers(value.headers);
    value.body_type = match value.body_type.trim() {
        "json" | "text" | "form" => value.body_type.trim().to_string(),
        _ => "none".to_string(),
    };
    value.body = sanitize_body(&value.body);
    let mut seen = HashSet::new();
    value.unresolved_variables = value
        .unresolved_variables
        .into_iter()
        .map(|name| sanitize_text(&name))
        .filter(|name| !name.is_empty() && seen.insert(name.clone()))
        .collect();
    value
}

/// 历史响应体只保留 10 万字符，超出标记截断。
fn trim_history_body(body: &str) -> (String, bool) {
    if body.chars().count() <= MAX_HISTORY_RESPONSE_BODY_CHARS {
        return (body.to_string(), false);
    }
    let clipped: String = body.chars().take(MAX_HISTORY_RESPONSE_BODY_CHARS).collect();
    (clipped, true)
}

fn default_collection(timestamp: &str) -> HttpCollection {
    HttpCollection {
        id: DEFAULT_COLLECTION_ID.to_string(),
        name: "默认集合".to_string(),
        description: "从旧项目 HTTP 集合页迁移而来的新仓默认集合。".to_string(),
        order: 0,
        created_at: timestamp.to_string(),
        updated_at: timestamp.to_string(),
    }
}

fn normalize_history(
    values: Vec<HttpExecutionHistoryRecord>,
    requests: &[HttpRequestRecord],
    environments: &[HttpEnvironment],
) -> Vec<HttpExecutionHistoryRecord> {
    let valid_requests: HashSet<&str> = requests.iter().map(|item| item.id.as_str()).collect();
    let valid_environments: HashSet<&str> =
        environments.iter().map(|item| item.id.as_str()).collect();
    let mut list: Vec<HttpExecutionHistoryRecord> = values
        .into_iter()
        .filter(|item| !item.id.is_empty() && valid_requests.contains(item.request_id.as_str()))
        .map(|item| {
            let (response_body, truncated_by_trim) = trim_history_body(&item.response_body);
            let environment_id = item
                .environment_id
                .map(|id| sanitize_text(&id))
                .filter(|id| !id.is_empty() && valid_environments.contains(id.as_str()));
            let request_name = sanitize_text(&item.request_name);
            let environment_name = item
                .environment_name
                .map(|name| sanitize_text(&name))
                .filter(|name| !name.is_empty());
            let status_text = sanitize_text(&item.status_text);
            let error_message = item
                .error_message
                .map(|message| sanitize_text(&message))
                .filter(|message| !message.is_empty());
            HttpExecutionHistoryRecord {
                id: item.id,
                request_id: item.request_id,
                request_name: if request_name.is_empty() {
                    "未命名请求".to_string()
                } else {
                    request_name
                },
                environment_id,
                environment_name,
                method: normalize_method(&item.method),
                url: sanitize_text(&item.url),
                executed_at: if item.executed_at.is_empty() {
                    now_iso()
                } else {
                    item.executed_at
                },
                duration_ms: item.duration_ms,
                ok: item.ok,
                status: item.status,
                status_text,
                response_headers: normalize_response_headers(item.response_headers),
                response_body_size_bytes: item.response_body_size_bytes,
                response_body,
                response_body_truncated: item.response_body_truncated || truncated_by_trim,
                resolved_request: normalize_resolved_request(item.resolved_request),
                error_message,
            }
        })
        .collect();

    list.sort_by(|left, right| right.executed_at.cmp(&left.executed_at));
    let mut per_request_count: HashMap<String, usize> = HashMap::new();
    list.retain(|item| {
        let count = per_request_count.entry(item.request_id.clone()).or_insert(0);
        if *count >= MAX_HISTORY_PER_REQUEST {
            false
        } else {
            *count += 1;
            true
        }
    });
    list.truncate(MAX_HISTORY_TOTAL);
    list
}

fn normalize(doc: HttpCollectionDocument) -> HttpCollectionDocument {
    let timestamp = if doc.updated_at.is_empty() {
        now_iso()
    } else {
        doc.updated_at.clone()
    };

    // 集合：按 id 去重（后出现的覆盖前者），缺默认集合时补默认集合。
    let mut collections: Vec<HttpCollection> = Vec::new();
    let mut seen_collections: HashSet<String> = HashSet::new();
    for collection in doc.collections {
        if collection.id.is_empty() {
            continue;
        }
        let cleaned = HttpCollection {
            id: collection.id.clone(),
            name: {
                let name = sanitize_text(&collection.name);
                if name.is_empty() {
                    "未命名集合".to_string()
                } else {
                    name
                }
            },
            description: sanitize_text(&collection.description),
            order: collection.order,
            created_at: if collection.created_at.is_empty() {
                timestamp.clone()
            } else {
                collection.created_at
            },
            updated_at: if collection.updated_at.is_empty() {
                timestamp.clone()
            } else {
                collection.updated_at
            },
        };
        if seen_collections.contains(&cleaned.id) {
            if let Some(existing) = collections.iter_mut().find(|item| item.id == cleaned.id) {
                *existing = cleaned;
            }
        } else {
            seen_collections.insert(cleaned.id.clone());
            collections.push(cleaned);
        }
    }
    if !seen_collections.contains(DEFAULT_COLLECTION_ID) {
        collections.push(default_collection(&timestamp));
    }
    collections.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.created_at.cmp(&right.created_at))
    });
    let collection_order: HashMap<String, usize> = collections
        .iter()
        .enumerate()
        .map(|(index, item)| (item.id.clone(), index))
        .collect();

    let mut requests: Vec<HttpRequestRecord> = doc
        .requests
        .into_iter()
        .filter(|request| !request.id.is_empty())
        .enumerate()
        .map(|(index, request)| {
            let name = sanitize_text(&request.name);
            HttpRequestRecord {
                id: request.id,
                collection_id: if collection_order.contains_key(&request.collection_id) {
                    request.collection_id
                } else {
                    DEFAULT_COLLECTION_ID.to_string()
                },
                name: if name.is_empty() {
                    format!("未命名请求 {}", index + 1)
                } else {
                    name
                },
                method: normalize_method(&request.method),
                url: sanitize_text(&request.url),
                description: sanitize_text(&request.description),
                headers: normalize_kv(request.headers),
                params: normalize_kv(request.params),
                body: normalize_body(request.body),
                auth: normalize_auth(request.auth),
                tags: sanitize_tags(&request.tags),
                order: request.order,
                created_at: if request.created_at.is_empty() {
                    timestamp.clone()
                } else {
                    request.created_at
                },
                updated_at: if request.updated_at.is_empty() {
                    timestamp.clone()
                } else {
                    request.updated_at
                },
            }
        })
        .collect();
    requests.sort_by(|left, right| {
        let left_collection = collection_order
            .get(&left.collection_id)
            .copied()
            .unwrap_or(usize::MAX);
        let right_collection = collection_order
            .get(&right.collection_id)
            .copied()
            .unwrap_or(usize::MAX);
        left_collection
            .cmp(&right_collection)
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.created_at.cmp(&right.created_at))
    });

    let mut environments: Vec<HttpEnvironment> = doc
        .environments
        .into_iter()
        .filter(|environment| !environment.id.is_empty())
        .enumerate()
        .map(|(index, environment)| {
            let name = sanitize_text(&environment.name);
            HttpEnvironment {
                id: environment.id,
                name: if name.is_empty() {
                    format!("未命名环境 {}", index + 1)
                } else {
                    name
                },
                variables: normalize_kv(environment.variables),
                order: environment.order,
                created_at: if environment.created_at.is_empty() {
                    timestamp.clone()
                } else {
                    environment.created_at
                },
                updated_at: if environment.updated_at.is_empty() {
                    timestamp.clone()
                } else {
                    environment.updated_at
                },
            }
        })
        .collect();
    environments.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.created_at.cmp(&right.created_at))
    });

    let history = normalize_history(doc.history, &requests, &environments);

    HttpCollectionDocument {
        version: 1,
        updated_at: timestamp,
        collections,
        requests,
        environments,
        history,
    }
}

/// 从环境变量集构造变量表；禁用项与空 key 被忽略。
fn create_variable_map(environment: Option<&HttpEnvironment>) -> HashMap<String, String> {
    let mut variables = HashMap::new();
    if let Some(environment) = environment {
        for item in &environment.variables {
            if !item.enabled || item.key.is_empty() {
                continue;
            }
            variables.insert(item.key.clone(), item.value.clone());
        }
    }
    variables
}

/// 替换 `{{ name }}` 占位符；未解析变量保留原样并记录。
fn replace_variables(
    value: &str,
    variables: &HashMap<String, String>,
    unresolved: &mut BTreeSet<String>,
) -> String {
    let mut output = String::with_capacity(value.len());
    let mut cursor = 0usize;
    while cursor < value.len() {
        let Some(relative) = value[cursor..].find("{{") else {
            output.push_str(&value[cursor..]);
            break;
        };
        let start = cursor + relative;
        output.push_str(&value[cursor..start]);
        let rest = &value[start + 2..];
        let Some(end_relative) = rest.find("}}") else {
            output.push_str(&value[start..]);
            break;
        };
        let inner = &rest[..end_relative];
        let name = inner.trim();
        let valid_name = !name.is_empty()
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-'));
        if valid_name {
            let matched_end = start + 2 + end_relative + 2;
            match variables.get(name) {
                Some(value) => output.push_str(value),
                None => {
                    unresolved.insert(name.to_string());
                    output.push_str(&value[start..matched_end]);
                }
            }
            cursor = matched_end;
        } else {
            // 不是合法占位符，原样输出前两个字符并继续扫描。
            output.push_str("{{");
            cursor = start + 2;
        }
    }
    output
}

fn has_header(headers: &[HttpHeader], key: &str) -> bool {
    headers
        .iter()
        .any(|header| header.key.eq_ignore_ascii_case(key))
}

fn set_header(headers: &mut Vec<HttpHeader>, key: &str, value: String) {
    headers.retain(|header| !header.key.eq_ignore_ascii_case(key));
    headers.push(HttpHeader {
        key: key.to_string(),
        value,
    });
}

fn basic_auth_header(username: &str, password: &str) -> String {
    format!("Basic {}", base64_encode(format!("{username}:{password}").as_bytes()))
}

fn build_url(base_url: &str, params: &[(String, String)]) -> Result<String, String> {
    if base_url.trim().is_empty() {
        return Err("请求 URL 不能为空".to_string());
    }
    let mut url = Url::parse(base_url)
        .map_err(|_| "请求 URL 必须是完整的 http:// 或 https:// 地址".to_string())?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("请求 URL 仅支持 http:// 或 https://".to_string());
    }
    if !params.is_empty() {
        let mut pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect();
        for (key, value) in params {
            if key.is_empty() {
                continue;
            }
            if let Some(existing) = pairs.iter_mut().find(|(k, _)| k == key) {
                existing.1 = value.clone();
            } else {
                pairs.push((key.clone(), value.clone()));
            }
        }
        url.set_query(None);
        {
            let mut query = url.query_pairs_mut();
            for (key, value) in pairs {
                query.append_pair(&key, &value);
            }
        }
    }
    Ok(url.to_string())
}

/// 解析请求与环境变量，产出真正要发送的快照。
pub(crate) fn resolve_request(
    request: &HttpRequestRecord,
    environment: Option<&HttpEnvironment>,
) -> Result<HttpResolvedRequest, String> {
    let variables = create_variable_map(environment);
    let mut unresolved: BTreeSet<String> = BTreeSet::new();

    let params: Vec<(String, String)> = request
        .params
        .iter()
        .filter(|item| item.enabled && !item.key.is_empty())
        .map(|item| {
            (
                replace_variables(&item.key, &variables, &mut unresolved),
                replace_variables(&item.value, &variables, &mut unresolved),
            )
        })
        .collect();

    let mut headers: Vec<HttpHeader> = request
        .headers
        .iter()
        .filter(|item| item.enabled && !item.key.is_empty())
        .map(|item| HttpHeader {
            key: replace_variables(&item.key, &variables, &mut unresolved),
            value: replace_variables(&item.value, &variables, &mut unresolved),
        })
        .collect();

    let body_type = match request.body.kind.trim() {
        "json" | "text" | "form" => request.body.kind.trim().to_string(),
        _ => "none".to_string(),
    };
    let body = if body_type == "none" {
        String::new()
    } else {
        replace_variables(&request.body.content, &variables, &mut unresolved)
    };

    match request.auth.kind.trim() {
        "bearer" if !request.auth.token.is_empty() => {
            let token = replace_variables(&request.auth.token, &variables, &mut unresolved);
            set_header(&mut headers, "Authorization", format!("Bearer {token}"));
        }
        "basic" => {
            let username = replace_variables(&request.auth.username, &variables, &mut unresolved);
            let password = replace_variables(&request.auth.password, &variables, &mut unresolved);
            set_header(
                &mut headers,
                "Authorization",
                basic_auth_header(&username, &password),
            );
        }
        _ => {}
    }

    if body_type == "json" && !body.is_empty() && !has_header(&headers, "content-type") {
        set_header(&mut headers, "Content-Type", "application/json".to_string());
    }
    if body_type == "form" && !body.is_empty() && !has_header(&headers, "content-type") {
        set_header(
            &mut headers,
            "Content-Type",
            "application/x-www-form-urlencoded".to_string(),
        );
    }

    let raw_url = replace_variables(&request.url, &variables, &mut unresolved);
    let url = build_url(&raw_url, &params)?;

    Ok(HttpResolvedRequest {
        request_id: request.id.clone(),
        environment_id: environment.map(|env| env.id.clone()),
        method: request.method.clone(),
        url,
        headers,
        body_type,
        body,
        unresolved_variables: unresolved.into_iter().collect(),
    })
}

/// 后台执行结果。
pub(crate) enum AsyncOutcome {
    Single {
        request: HttpRequestRecord,
        environment: Option<HttpEnvironment>,
        result: HttpExecuteRequestResult,
    },
    Batch {
        results: Vec<(HttpRequestRecord, HttpExecuteRequestResult)>,
    },
}

#[derive(Default)]
struct AsyncSlot {
    running: bool,
    outcome: Option<AsyncOutcome>,
    error: Option<String>,
}

/// 后台执行器：同一时刻只运行一个任务，避免用户连续点击造成并发堆积。
#[derive(Clone, Default)]
pub(crate) struct HttpRunner {
    slot: Arc<Mutex<AsyncSlot>>,
}

impl HttpRunner {
    pub fn is_running(&self) -> bool {
        self.slot.lock().map(|slot| slot.running).unwrap_or(false)
    }

    fn take(&self) -> (Option<AsyncOutcome>, Option<String>) {
        match self.slot.lock() {
            Ok(mut slot) => (slot.outcome.take(), slot.error.take()),
            Err(_) => (None, Some("后台任务状态锁损坏".to_string())),
        }
    }

    fn begin(&self) -> bool {
        match self.slot.lock() {
            Ok(mut slot) => {
                // 工作线程完成到 UI 取走结果之间仍占用槽位，防止下一次提交覆盖回执。
                if slot.running || slot.outcome.is_some() || slot.error.is_some() {
                    false
                } else {
                    slot.running = true;
                    true
                }
            }
            Err(_) => false,
        }
    }

    /// 在后台线程执行单个请求；完成后通过 `waker` 唤醒 UI 重绘。
    pub fn start_single(
        &self,
        waker: Waker,
        request: HttpRequestRecord,
        environment: Option<HttpEnvironment>,
        timeout_ms: Option<u64>,
    ) -> bool {
        if !self.begin() {
            return false;
        }
        let shared = self.slot.clone();
        std::thread::spawn(move || {
            let outcome = exec::execute_request(&request, environment.as_ref(), timeout_ms);
            if let Ok(mut slot) = shared.lock() {
                match outcome {
                    Ok(result) => {
                        slot.outcome = Some(AsyncOutcome::Single {
                            request,
                            environment,
                            result,
                        });
                    }
                    Err(error) => slot.error = Some(error),
                }
                slot.running = false;
            }
            waker.wake();
        });
        true
    }

    /// 批量执行：按请求顺序串行发送，降低同时压垮目标服务或本机网络的风险。
    pub fn start_batch(
        &self,
        waker: Waker,
        requests: Vec<HttpRequestRecord>,
        environment: Option<HttpEnvironment>,
        timeout_ms: Option<u64>,
    ) -> bool {
        if requests.is_empty() || !self.begin() {
            return false;
        }
        let shared = self.slot.clone();
        std::thread::spawn(move || {
            let mut results = Vec::new();
            let mut error_message: Option<String> = None;
            for request in requests {
                match exec::execute_request(&request, environment.as_ref(), timeout_ms) {
                    Ok(result) => results.push((request, result)),
                    Err(error) => {
                        error_message = Some(format!("第 {} 条请求解析失败，批量执行已停止：{error}", results.len() + 1));
                        break;
                    }
                }
            }
            if let Ok(mut slot) = shared.lock() {
                // 解析失败不撤销之前实际发出的请求，也不自动重发。
                slot.error = error_message;
                if !results.is_empty() {
                    slot.outcome = Some(AsyncOutcome::Batch { results });
                }
                slot.running = false;
            }
            waker.wake();
        });
        true
    }
}

pub(crate) struct HttpState {
    pub doc: HttpCollectionDocument,
    pub runner: HttpRunner,
}

impl HttpState {
    pub fn load(raw: Option<&str>) -> Result<Self, String> {
        let doc = match raw {
            Some(text) => serde_json::from_str::<HttpCollectionDocument>(text)
                .map_err(|error| format!("解析 httpCollections 文档失败：{error}"))?,
            None => HttpCollectionDocument::default(),
        };
        Ok(Self {
            doc: normalize(doc),
            runner: HttpRunner::default(),
        })
    }

    pub fn save(&self, db: &Connection) -> Result<(), String> {
        storage::write_document(db, storage::KEY_HTTP_COLLECTIONS, &self.doc)
    }

    pub fn find_request(&self, id: &str) -> Option<&HttpRequestRecord> {
        self.doc.requests.iter().find(|item| item.id == id)
    }

    pub fn find_collection(&self, id: &str) -> Option<&HttpCollection> {
        self.doc.collections.iter().find(|item| item.id == id)
    }

    pub fn find_environment(&self, id: &str) -> Option<&HttpEnvironment> {
        self.doc.environments.iter().find(|item| item.id == id)
    }

    pub fn requests_in_collection(&self, collection_id: &str) -> Vec<&HttpRequestRecord> {
        self.doc
            .requests
            .iter()
            .filter(|item| item.collection_id == collection_id)
            .collect()
    }

    pub fn save_collection(
        &mut self,
        id: Option<&str>,
        name: &str,
        description: &str,
    ) -> Result<String, String> {
        let name = sanitize_text(name);
        if name.is_empty() {
            return Err("集合名称不能为空".to_string());
        }
        let description = sanitize_text(description);
        let timestamp = now_iso();
        if let Some(collection_id) = id
            && let Some(collection) = self
                .doc
                .collections
                .iter_mut()
                .find(|item| item.id == collection_id)
        {
            collection.name = name;
            collection.description = description;
            collection.updated_at = timestamp.clone();
            self.doc.updated_at = timestamp;
            return Ok(collection_id.to_string());
        }
        let id = new_id("hcol");
        let order = self
            .doc
            .collections
            .iter()
            .map(|item| item.order)
            .max()
            .unwrap_or(-1)
            + 1;
        self.doc.collections.push(HttpCollection {
            id: id.clone(),
            name,
            description,
            order,
            created_at: timestamp.clone(),
            updated_at: timestamp.clone(),
        });
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(id)
    }

    /// 集合拖拽排序：把 `source_id` 移动到 `target_id` 原来的位置，
    /// 按新顺序重写全部集合的 `order` 并刷新 `updatedAt`；无效拖拽（同项/未知 id）返回 false。
    pub fn reorder_collections(&mut self, source_id: &str, target_id: &str) -> bool {
        let current: Vec<String> = self
            .doc
            .collections
            .iter()
            .map(|collection| collection.id.clone())
            .collect();
        let Some(reordered) = drag_reordered_ids(&current, source_id, target_id) else {
            return false;
        };
        let timestamp = now_iso();
        let new_order: HashMap<String, i64> = reordered
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index as i64))
            .collect();
        for collection in &mut self.doc.collections {
            if let Some(order) = new_order.get(&collection.id) {
                collection.order = *order;
                collection.updated_at = timestamp.clone();
            }
        }
        self.doc.updated_at = timestamp;
        self.resort();
        true
    }

    fn next_request_order(&self, collection_id: &str, ignore_id: Option<&str>) -> i64 {
        self.doc
            .requests
            .iter()
            .filter(|item| {
                item.collection_id == collection_id && Some(item.id.as_str()) != ignore_id
            })
            .map(|item| item.order)
            .max()
            .unwrap_or(-1)
            + 1
    }

    /// 保存请求草稿（UI 表单形态）。
    pub fn save_request_draft(&mut self, draft: &RequestDraft) -> Result<String, String> {
        let new_request = NewHttpRequest {
            name: sanitize_text(&draft.name),
            method: normalize_method(&draft.method),
            url: sanitize_text(&draft.url),
            description: sanitize_text(&draft.description),
            headers: parse_kv_text(&draft.headers_text),
            params: parse_kv_text(&draft.params_text),
            body: normalize_body(HttpBody {
                kind: draft.body_type.clone(),
                content: draft.body_content.clone(),
            }),
            auth: normalize_auth(HttpAuth {
                kind: draft.auth_type.clone(),
                token: draft.auth_token.clone(),
                username: draft.auth_username.clone(),
                password: draft.auth_password.clone(),
            }),
            tags: parse_tags_text(&draft.tags),
        };
        if new_request.name.is_empty() {
            return Err("请求名称不能为空".to_string());
        }
        let collection_id = if self
            .doc
            .collections
            .iter()
            .any(|item| item.id == draft.collection_id)
        {
            draft.collection_id.clone()
        } else {
            DEFAULT_COLLECTION_ID.to_string()
        };
        let timestamp = now_iso();
        let target_id = match draft.id.as_deref().filter(|id| !id.is_empty()) {
            Some(existing_id) if self.doc.requests.iter().any(|r| r.id == existing_id) => {
                let index = self
                    .doc
                    .requests
                    .iter()
                    .position(|r| r.id == existing_id)
                    .unwrap();
                let current = self.doc.requests[index].clone();
                let order = if current.collection_id == collection_id {
                    current.order
                } else {
                    self.next_request_order(&collection_id, Some(existing_id))
                };
                self.doc.requests[index] = HttpRequestRecord {
                    id: current.id.clone(),
                    collection_id,
                    name: new_request.name,
                    method: new_request.method,
                    url: new_request.url,
                    description: new_request.description,
                    headers: normalize_kv(new_request.headers),
                    params: normalize_kv(new_request.params),
                    body: new_request.body,
                    auth: new_request.auth,
                    tags: sanitize_tags(&new_request.tags),
                    order,
                    created_at: current.created_at,
                    updated_at: timestamp.clone(),
                };
                current.id
            }
            _ => {
                let id = new_id("hreq");
                let order = self.next_request_order(&collection_id, None);
                self.doc.requests.push(HttpRequestRecord {
                    id: id.clone(),
                    collection_id,
                    name: new_request.name,
                    method: new_request.method,
                    url: new_request.url,
                    description: new_request.description,
                    headers: normalize_kv(new_request.headers),
                    params: normalize_kv(new_request.params),
                    body: new_request.body,
                    auth: new_request.auth,
                    tags: sanitize_tags(&new_request.tags),
                    order,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                });
                id
            }
        };
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(target_id)
    }

    /// 同集合内拖拽排序：把 `source_id` 移动到 `target_id` 原来的位置，
    /// 按新顺序重写集合内请求的 `order` 并刷新 `updatedAt`；
    /// 无效拖拽（同项/跨集合/未知 id）返回 false。
    pub fn reorder_requests(
        &mut self,
        collection_id: &str,
        source_id: &str,
        target_id: &str,
    ) -> bool {
        let current: Vec<String> = self
            .doc
            .requests
            .iter()
            .filter(|request| request.collection_id == collection_id)
            .map(|request| request.id.clone())
            .collect();
        let Some(reordered) = drag_reordered_ids(&current, source_id, target_id) else {
            return false;
        };
        let timestamp = now_iso();
        let new_order: HashMap<String, i64> = reordered
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index as i64))
            .collect();
        for request in &mut self.doc.requests {
            if let Some(order) = new_order.get(&request.id) {
                request.order = *order;
                request.updated_at = timestamp.clone();
            }
        }
        self.doc.updated_at = timestamp;
        self.resort();
        true
    }

    /// 批量导入外部格式（cURL / Postman / OpenAPI / Apifox）解析出的请求。
    pub fn add_requests(&mut self, collection_id: &str, items: &[NewHttpRequest]) -> usize {
        let collection_id = if self
            .doc
            .collections
            .iter()
            .any(|item| item.id == collection_id)
        {
            collection_id.to_string()
        } else {
            DEFAULT_COLLECTION_ID.to_string()
        };
        let timestamp = now_iso();
        let mut added = 0usize;
        for item in items {
            let name = sanitize_text(&item.name);
            let order = self.next_request_order(&collection_id, None);
            self.doc.requests.push(HttpRequestRecord {
                id: new_id("hreq"),
                collection_id: collection_id.clone(),
                name: if name.is_empty() {
                    format!("{} {}", normalize_method(&item.method), item.url)
                } else {
                    name
                },
                method: normalize_method(&item.method),
                url: sanitize_text(&item.url),
                description: sanitize_text(&item.description),
                headers: normalize_kv(item.headers.clone()),
                params: normalize_kv(item.params.clone()),
                body: normalize_body(item.body.clone()),
                auth: normalize_auth(item.auth.clone()),
                tags: sanitize_tags(&item.tags),
                order,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
            });
            added += 1;
        }
        if added > 0 {
            self.doc.updated_at = timestamp;
            self.resort();
        }
        added
    }

    pub fn delete_request(&mut self, id: &str) -> bool {
        let before = self.doc.requests.len();
        self.doc.requests.retain(|item| item.id != id);
        let removed = before != self.doc.requests.len();
        if removed {
            self.doc.history.retain(|item| item.request_id != id);
            self.doc.updated_at = now_iso();
        }
        removed
    }

    pub fn save_environment_draft(&mut self, draft: &EnvironmentDraft) -> Result<String, String> {
        let name = sanitize_text(&draft.name);
        if name.is_empty() {
            return Err("环境名称不能为空".to_string());
        }
        let variables = normalize_kv(parse_kv_text(&draft.variables_text));
        let timestamp = now_iso();
        let target_id = match draft.id.as_deref().filter(|id| !id.is_empty()) {
            Some(existing_id)
                if self
                    .doc
                    .environments
                    .iter()
                    .any(|item| item.id == existing_id) =>
            {
                let index = self
                    .doc
                    .environments
                    .iter()
                    .position(|item| item.id == existing_id)
                    .unwrap();
                let current = &mut self.doc.environments[index];
                current.name = name;
                current.variables = variables;
                current.updated_at = timestamp.clone();
                current.id.clone()
            }
            _ => {
                let id = new_id("henv");
                let order = self
                    .doc
                    .environments
                    .iter()
                    .map(|item| item.order)
                    .max()
                    .unwrap_or(-1)
                    + 1;
                self.doc.environments.push(HttpEnvironment {
                    id: id.clone(),
                    name,
                    variables,
                    order,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                });
                id
            }
        };
        self.doc.updated_at = timestamp;
        self.resort();
        Ok(target_id)
    }

    pub fn delete_environment(&mut self, id: &str) -> bool {
        let before = self.doc.environments.len();
        self.doc.environments.retain(|item| item.id != id);
        let removed = before != self.doc.environments.len();
        if removed {
            self.doc.updated_at = now_iso();
        }
        removed
    }

    pub fn clear_history(&mut self, request_id: Option<&str>) -> usize {
        let before = self.doc.history.len();
        match request_id {
            Some(request_id) => self.doc.history.retain(|item| item.request_id != request_id),
            None => self.doc.history.clear(),
        }
        let removed = before - self.doc.history.len();
        if removed > 0 {
            self.doc.updated_at = now_iso();
        }
        removed
    }

    fn append_history(
        &mut self,
        request: &HttpRequestRecord,
        environment: Option<&HttpEnvironment>,
        result: &HttpExecuteRequestResult,
    ) {
        let (response_body, trimmed) = trim_history_body(&result.body);
        let record = HttpExecutionHistoryRecord {
            id: new_id("hhist"),
            request_id: request.id.clone(),
            request_name: request.name.clone(),
            environment_id: environment.map(|env| env.id.clone()),
            environment_name: environment.map(|env| env.name.clone()),
            method: result.resolved_request.method.clone(),
            url: result.resolved_request.url.clone(),
            executed_at: result.executed_at.clone(),
            duration_ms: result.duration_ms,
            ok: result.ok,
            status: result.status,
            status_text: result.status_text.clone(),
            response_headers: result.headers.clone(),
            response_body,
            response_body_size_bytes: result.body_size_bytes,
            response_body_truncated: trimmed,
            resolved_request: result.resolved_request.clone(),
            error_message: result.error_message.clone(),
        };
        let mut all = Vec::with_capacity(self.doc.history.len() + 1);
        all.push(record);
        all.extend(self.doc.history.drain(..));
        self.doc.history = normalize_history(all, &self.doc.requests, &self.doc.environments);
        self.doc.updated_at = result.executed_at.clone();
    }

    fn apply_outcome(&mut self, outcome: AsyncOutcome) -> (bool, String) {
        match outcome {
            AsyncOutcome::Single {
                request,
                environment,
                result,
            } => {
                let status = if result.ok {
                    format!("{} {}", result.status, result.status_text)
                } else {
                    result
                        .error_message
                        .clone()
                        .unwrap_or_else(|| format!("{} {}", result.status, result.status_text))
                };
                self.append_history(&request, environment.as_ref(), &result);
                (result.ok, format!("执行完成：{status}（{} ms）", result.duration_ms))
            }
            AsyncOutcome::Batch { results } => {
                let total = results.len();
                let succeeded = results.iter().filter(|(_, result)| result.ok).count();
                let failed = total - succeeded;
                for (request, result) in &results {
                    let environment = result
                        .environment_id
                        .as_deref()
                        .and_then(|id| self.doc.environments.iter().find(|env| env.id == id))
                        .cloned();
                    self.append_history(request, environment.as_ref(), result);
                }
                (failed == 0, format!("已执行 {total} 个，成功 {succeeded} 个，失败 {failed} 个"))
            }
        }
    }

    /// 每帧开头调用：把后台线程结果写入历史并持久化。
    pub fn poll(&mut self, view: &mut ui::HttpUi, db: &Connection) {
        let (outcome, error) = self.runner.take();
        if let Some(outcome) = outcome {
            // 追加历史会挤掉超限的旧记录，写入失败必须连同原顺序和更新时间一起恢复。
            let history = self.doc.history.clone();
            let updated_at = self.doc.updated_at.clone();
            let (ok, mut message) = self.apply_outcome(outcome);
            if let Some(reason) = &error {
                message.push_str(&format!("；{reason}"));
            }
            match self.save(db) {
                Ok(()) => view.status = Some((ok && error.is_none(), message)),
                Err(error) => {
                    self.doc.history = history;
                    self.doc.updated_at = updated_at;
                    view.status = Some((false, format!("{message}；历史未保存：{error}")));
                }
            }
        } else if let Some(error) = error {
            view.status = Some((false, error));
        }
    }

    /// 供父级搜索弹窗使用。
    pub fn search(&self, query_lower: &str) -> Vec<(String, String, String)> {
        let mut results = Vec::new();
        for request in &self.doc.requests {
            let (name, path) = request.public_labels();
            let haystack = format!(
                "{} {} {} {} {}",
                name,
                path,
                request.description,
                request.tags.join(" "),
                request.method
            )
            .to_lowercase();
            if query_lower.is_empty() || haystack.contains(query_lower) {
                results.push((
                    "http".to_string(),
                    request.id.clone(),
                    format!("{} {name}", request.method),
                ));
            }
        }
        for environment in &self.doc.environments {
            // 环境变量值可能包含令牌，只匹配环境名和变量名。
            if !query_lower.is_empty()
                && (environment.name.to_lowercase().contains(query_lower)
                    || environment.variables.iter().any(|v| v.key.to_lowercase().contains(query_lower)))
            {
                results.push((
                    "http".to_string(),
                    environment.id.clone(),
                    format!("环境：{}", environment.name),
                ));
            }
        }
        results
    }

    fn redacted_header_value(header: &HttpKeyValue) -> String {
        const SENSITIVE: [&str; 10] = [
            "authorization",
            "x-api-key",
            "api-key",
            "token",
            "x-token",
            "bearer",
            "cookie",
            "set-cookie",
            "proxy-authorization",
            "x-auth-token",
        ];
        let key = header.key.trim().to_lowercase();
        if SENSITIVE.contains(&key.as_str()) && !header.value.is_empty() {
            "***REDACTED***".to_string()
        } else {
            header.value.clone()
        }
    }

    /// 复核只带请求结构，查询值、认证信息和正文都可能包含凭证。
    pub fn review(&self, id: &str) -> Option<String> {
        let request = self.find_request(id)?;
        let mut output = String::new();
        output.push_str("[HTTP 请求复核草稿]\n");
        output.push_str("（敏感请求头与认证凭据已脱敏）\n");
        output.push_str(&format!("集合：{}\n", self.collection_name(&request.collection_id)));
        let (name, path) = request.public_labels();
        output.push_str(&format!("名称：{name}\n"));
        output.push_str(&format!("请求：{} {}\n", request.method, path));
        if !request.description.is_empty() {
            output.push_str(&format!("说明：{}\n", request.description));
        }
        if !request.tags.is_empty() {
            output.push_str(&format!("标签：{}\n", request.tags.join(", ")));
        }
        if !request.params.is_empty() {
            output.push_str("查询参数：\n");
            for param in &request.params {
                output.push_str(&format!(
                    "- {}={}（{}）\n",
                    param.key,
                    "***REDACTED***",
                    if param.enabled { "启用" } else { "禁用" }
                ));
            }
        }
        if !request.headers.is_empty() {
            output.push_str("请求头：\n");
            for header in &request.headers {
                output.push_str(&format!(
                    "- {}: {}（{}）\n",
                    header.key,
                    Self::redacted_header_value(header),
                    if header.enabled { "启用" } else { "禁用" }
                ));
            }
        }
        if request.body.kind != "none" && !request.body.content.is_empty() {
            output.push_str(&format!("请求体（{}）：已省略\n", request.body.kind));
        }
        match request.auth.kind.as_str() {
            "bearer" => output.push_str(&format!(
                "认证：Bearer（token：{}）\n",
                if request.auth.token.is_empty() {
                    "未设置"
                } else {
                    "***REDACTED***"
                }
            )),
            "basic" => output.push_str(&format!(
                "认证：Basic（用户名：{}，密码：{}）\n",
                if request.auth.username.is_empty() {
                    "未设置"
                } else {
                    "***REDACTED***"
                },
                if request.auth.password.is_empty() {
                    "未设置"
                } else {
                    "***REDACTED***"
                }
            )),
            _ => output.push_str("认证：无\n"),
        }
        Some(output.trim_end().to_string())
    }

    pub fn collection_name(&self, id: &str) -> String {
        self.find_collection(id)
            .map(|item| item.name.clone())
            .unwrap_or_else(|| "未命名集合".to_string())
    }

    fn resort(&mut self) {
        self.doc.collections.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
        // 集合映射在集合自身排序后重建，否则重排集合后请求会沿用旧集合索引次序。
        let collection_order: HashMap<String, usize> = self
            .doc
            .collections
            .iter()
            .enumerate()
            .map(|(index, item)| (item.id.clone(), index))
            .collect();
        self.doc.requests.sort_by(|left, right| {
            let left_collection = collection_order
                .get(&left.collection_id)
                .copied()
                .unwrap_or(usize::MAX);
            let right_collection = collection_order
                .get(&right.collection_id)
                .copied()
                .unwrap_or(usize::MAX);
            left_collection
                .cmp(&right_collection)
                .then_with(|| left.order.cmp(&right.order))
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
        self.doc.environments.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.created_at.cmp(&right.created_at))
        });
    }

    /// 供测试与 UI 使用：构造当前选中环境的克隆。
    pub(crate) fn selected_environment(&self, environment_id: &str) -> Option<HttpEnvironment> {
        if environment_id.is_empty() {
            return None;
        }
        self.find_environment(environment_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::ui::HttpUi;
    use super::*;
    use serde_json::{Value, json};

    fn sample_request() -> HttpRequestRecord {
        HttpRequestRecord {
            id: "req1".into(),
            collection_id: DEFAULT_COLLECTION_ID.into(),
            name: "获取用户".into(),
            method: "POST".into(),
            url: "https://api.example.com/users/{{id}}".into(),
            description: "测试".into(),
            headers: vec![HttpKeyValue {
                id: "h1".into(),
                key: "X-Token".into(),
                value: "{{token}}".into(),
                enabled: true,
                description: String::new(),
            }],
            params: vec![HttpKeyValue {
                id: "p1".into(),
                key: "q".into(),
                value: "{{query}}".into(),
                enabled: true,
                description: String::new(),
            }],
            body: HttpBody {
                kind: "json".into(),
                content: "{\"name\":\"{{name}}\"}".into(),
            },
            auth: HttpAuth {
                kind: "bearer".into(),
                token: "{{secret}}".into(),
                username: String::new(),
                password: String::new(),
            },
            tags: vec!["测试".into()],
            order: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn defaults_include_default_collection() {
        let state = HttpState::load(None).unwrap();
        assert_eq!(state.doc.collections.len(), 1);
        assert_eq!(state.doc.collections[0].id, DEFAULT_COLLECTION_ID);
        assert!(state.doc.requests.is_empty());
        assert!(state.doc.environments.is_empty());
        assert!(state.doc.history.is_empty());
    }

    #[test]
    fn explicit_empty_collections_gets_default_collection() {
        let raw = json!({"collections": [], "requests": [], "environments": [], "history": []});
        let state = HttpState::load(Some(&raw.to_string())).unwrap();
        assert_eq!(state.doc.collections[0].id, DEFAULT_COLLECTION_ID);
    }

    #[test]
    fn resolve_request_replaces_env_and_injects_headers() {
        let environment = HttpEnvironment {
            id: "env1".into(),
            name: "开发".into(),
            variables: vec![
                HttpKeyValue {
                    id: "v1".into(),
                    key: "id".into(),
                    value: "42".into(),
                    enabled: true,
                    description: String::new(),
                },
                HttpKeyValue {
                    id: "v2".into(),
                    key: "token".into(),
                    value: "abc".into(),
                    enabled: true,
                    description: String::new(),
                },
                HttpKeyValue {
                    id: "v3".into(),
                    key: "query".into(),
                    value: "hello world".into(),
                    enabled: true,
                    description: String::new(),
                },
                HttpKeyValue {
                    id: "v4".into(),
                    key: "name".into(),
                    value: "狗狗".into(),
                    enabled: true,
                    description: String::new(),
                },
                HttpKeyValue {
                    id: "v5".into(),
                    key: "secret".into(),
                    value: "s3cr3t".into(),
                    enabled: true,
                    description: String::new(),
                },
            ],
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let resolved = resolve_request(&sample_request(), Some(&environment)).unwrap();
        assert_eq!(resolved.url, "https://api.example.com/users/42?q=hello+world");
        assert_eq!(resolved.body_type, "json");
        assert_eq!(resolved.body, "{\"name\":\"狗狗\"}");
        assert!(resolved.unresolved_variables.is_empty());
        let token = resolved
            .headers
            .iter()
            .find(|h| h.key == "X-Token")
            .unwrap();
        assert_eq!(token.value, "abc");
        let auth = resolved
            .headers
            .iter()
            .find(|h| h.key == "Authorization")
            .unwrap();
        assert_eq!(auth.value, "Bearer s3cr3t");
        let content_type = resolved
            .headers
            .iter()
            .find(|h| h.key == "Content-Type")
            .unwrap();
        assert_eq!(content_type.value, "application/json");
        assert_eq!(resolved.environment_id.as_deref(), Some("env1"));
    }

    #[test]
    fn unresolved_variables_are_preserved_and_reported() {
        let resolved = resolve_request(&sample_request(), None).unwrap();
        // 未解析占位符保留在 URL 中并按 URL 规则编码，同时记录变量名供 UI 警告。
        assert_eq!(
            resolved.url,
            "https://api.example.com/users/%7B%7Bid%7D%7D?q=%7B%7Bquery%7D%7D"
        );
        assert_eq!(
            resolved.unresolved_variables,
            vec!["id", "name", "query", "secret", "token"]
        );
        assert_eq!(resolved.body, "{\"name\":\"{{name}}\"}");
    }

    #[test]
    fn basic_auth_and_get_body_behavior() {
        let mut request = sample_request();
        request.auth = HttpAuth {
            kind: "basic".into(),
            token: String::new(),
            username: "user".into(),
            password: "pass".into(),
        };
        request.body = HttpBody {
            kind: "none".into(),
            content: "ignored".into(),
        };
        let resolved = resolve_request(&request, None).unwrap();
        let auth = resolved
            .headers
            .iter()
            .find(|h| h.key == "Authorization")
            .unwrap();
        assert_eq!(auth.value, "Basic dXNlcjpwYXNz");
        assert_eq!(resolved.body_type, "none");
        assert_eq!(resolved.body, "");
    }

    #[test]
    fn invalid_urls_are_rejected() {
        let mut request = sample_request();
        request.url = "not a url".into();
        assert!(resolve_request(&request, None).is_err());
        request.url = "ftp://example.com/f".into();
        assert!(resolve_request(&request, None).is_err());
        request.url = "   ".into();
        assert!(resolve_request(&request, None).is_err());
    }

    #[test]
    fn save_request_and_environment_persist_fields() {
        let mut state = HttpState::load(None).unwrap();
        let id = state
            .save_request_draft(&RequestDraft {
                id: None,
                collection_id: DEFAULT_COLLECTION_ID.into(),
                name: "登录".into(),
                method: "post".into(),
                url: " https://example.com/login ".into(),
                description: "说明".into(),
                headers_text: "Content-Type: application/json\n# X-Old: 1".into(),
                params_text: "a: 1".into(),
                body_type: "json".into(),
                body_content: "{\"u\":\"a\"}".into(),
                auth_type: "bearer".into(),
                auth_token: "tok".into(),
                auth_username: String::new(),
                auth_password: String::new(),
                tags: "登录, 冒烟".into(),
            })
            .unwrap();
        let request = state.find_request(&id).unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, "https://example.com/login");
        assert_eq!(request.headers.len(), 2);
        assert!(!request.headers[1].enabled);
        assert_eq!(request.tags, vec!["登录", "冒烟"]);

        let env_id = state
            .save_environment_draft(&EnvironmentDraft {
                id: None,
                name: "测试环境".into(),
                variables_text: "base_url: https://api.example.com\ntoken: abc".into(),
            })
            .unwrap();
        let env = state.find_environment(&env_id).unwrap();
        assert_eq!(env.variables.len(), 2);
        assert_eq!(env.variables[0].value, "https://api.example.com");
    }

    #[test]
    fn reorder_requests_moves_within_collection_and_persists() {
        let mut state = HttpState::load(None).unwrap();
        let mut ids = Vec::new();
        for name in ["A", "B", "C"] {
            ids.push(
                state
                    .save_request_draft(&RequestDraft {
                        id: None,
                        collection_id: DEFAULT_COLLECTION_ID.into(),
                        name: name.into(),
                        method: "GET".into(),
                        url: "https://example.com/a".into(),
                        ..Default::default()
                    })
                    .unwrap(),
            );
        }
        let other_collection = state.save_collection(None, "其他集合", "").unwrap();
        let other_id = state
            .save_request_draft(&RequestDraft {
                id: None,
                collection_id: other_collection.clone(),
                name: "X".into(),
                method: "GET".into(),
                url: "https://example.com/x".into(),
                ..Default::default()
            })
            .unwrap();

        // 向后拖：A 移到 C 位置后顺序为 B、C、A。
        assert!(state.reorder_requests(DEFAULT_COLLECTION_ID, &ids[0], &ids[2]));
        let names: Vec<String> = state
            .requests_in_collection(DEFAULT_COLLECTION_ID)
            .into_iter()
            .map(|request| request.name.clone())
            .collect();
        assert_eq!(names, vec!["B", "C", "A"]);
        let orders: Vec<i64> = state
            .requests_in_collection(DEFAULT_COLLECTION_ID)
            .into_iter()
            .map(|request| request.order)
            .collect();
        assert_eq!(orders, vec![0, 1, 2]);
        // 跨越集合、同项、未知 id 均不生效。
        assert!(!state.reorder_requests(DEFAULT_COLLECTION_ID, &ids[0], &other_id));
        assert!(!state.reorder_requests(DEFAULT_COLLECTION_ID, &ids[0], &ids[0]));
        assert!(!state.reorder_requests(DEFAULT_COLLECTION_ID, "missing", &ids[0]));

        let db = memory_db();
        state.save(&db).unwrap();
        let raw = storage::read_document(&db, storage::KEY_HTTP_COLLECTIONS)
            .unwrap()
            .unwrap();
        let reloaded = HttpState::load(Some(&raw)).unwrap();
        let names: Vec<String> = reloaded
            .requests_in_collection(DEFAULT_COLLECTION_ID)
            .into_iter()
            .map(|request| request.name.clone())
            .collect();
        assert_eq!(names, vec!["B", "C", "A"]);
        let other_names: Vec<String> = reloaded
            .requests_in_collection(&other_collection)
            .into_iter()
            .map(|request| request.name.clone())
            .collect();
        assert_eq!(other_names, vec!["X"]);
    }

    #[test]
    fn reorder_collections_moves_and_persists() {
        let mut state = HttpState::load(None).unwrap();
        let b = state.save_collection(None, "B", "").unwrap();
        let c = state.save_collection(None, "C", "").unwrap();
        let db = memory_db();

        // 向后拖：默认集合移到 C 位置后顺序为 B、C、默认集合，并保留选中 B。
        let mut view = HttpUi::default();
        view.selected_collection = b.clone();
        assert!(ui::reorder_collections_and_persist(
            &mut state,
            &mut view,
            &db,
            DEFAULT_COLLECTION_ID,
            &c
        ));
        assert_eq!(view.selected_collection, b);
        let names: Vec<String> = state
            .doc
            .collections
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(names, vec!["B", "C", "默认集合"]);
        let orders: Vec<i64> = state.doc.collections.iter().map(|item| item.order).collect();
        assert_eq!(orders, vec![0, 1, 2]);

        // 向前拖：C 移到 B 原位置后顺序为 C、B、默认集合。
        assert!(state.reorder_collections(&c, &b));
        let names: Vec<String> = state
            .doc
            .collections
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(names, vec!["C", "B", "默认集合"]);
        assert!(!state.reorder_collections(&b, &b));
        assert!(!state.reorder_collections("missing", &b));
        state.save(&db).unwrap();

        let raw = storage::read_document(&db, storage::KEY_HTTP_COLLECTIONS)
            .unwrap()
            .unwrap();
        let reloaded = HttpState::load(Some(&raw)).unwrap();
        let names: Vec<String> = reloaded
            .doc
            .collections
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(names, vec!["C", "B", "默认集合"]);
        let orders: Vec<i64> = reloaded
            .doc
            .collections
            .iter()
            .map(|item| item.order)
            .collect();
        assert_eq!(orders, vec![0, 1, 2]);
    }

    #[test]
    fn reorder_collections_rolls_back_and_reports_error_when_save_fails() {
        let mut state = HttpState::load(None).unwrap();
        let b = state.save_collection(None, "B", "").unwrap();
        let mut view = HttpUi::default();
        view.selected_collection = b.clone();
        // 未建 app_documents 表，保存必然失败。
        let bad_db = Connection::open_in_memory().unwrap();
        assert!(!ui::reorder_collections_and_persist(
            &mut state,
            &mut view,
            &bad_db,
            DEFAULT_COLLECTION_ID,
            &b
        ));
        assert_eq!(view.selected_collection, b);
        let names: Vec<String> = state
            .doc
            .collections
            .iter()
            .map(|item| item.name.clone())
            .collect();
        assert_eq!(names, vec!["默认集合", "B"]);
        match &view.status {
            Some((false, message)) => {
                assert!(message.contains("写入文档键 httpCollections 失败"))
            }
            other => panic!("保存失败应显示错误状态，实际：{other:?}"),
        }
    }

    #[test]
    fn history_is_trimmed_and_capped() {
        let mut state = HttpState::load(None).unwrap();
        let id = state
            .save_request_draft(&RequestDraft {
                id: None,
                collection_id: DEFAULT_COLLECTION_ID.into(),
                name: "r".into(),
                method: "GET".into(),
                url: "https://example.com".into(),
                ..Default::default()
            })
            .unwrap();
        let request = state.find_request(&id).unwrap().clone();
        let big = "x".repeat(MAX_HISTORY_RESPONSE_BODY_CHARS + 5);
        let result = HttpExecuteRequestResult {
            request_id: id.clone(),
            environment_id: None,
            executed_at: now_iso(),
            duration_ms: 5,
            ok: true,
            status: 200,
            status_text: "OK".into(),
            headers: vec![HttpHeader {
                key: "Content-Type".into(),
                value: "text/plain".into(),
            }],
            body: big,
            body_size_bytes: 100_005,
            resolved_request: HttpResolvedRequest {
                request_id: id.clone(),
                environment_id: None,
                method: "GET".into(),
                url: "https://example.com/".into(),
                headers: Vec::new(),
                body_type: "none".into(),
                body: String::new(),
                unresolved_variables: Vec::new(),
            },
            error_message: None,
        };
        // 同一请求写超过 50 条历史，验证单请求上限。
        for _ in 0..60 {
            let mut r = result.clone();
            r.executed_at = format!("2026-01-01T00:00:{:02}Z", state.doc.history.len() % 60);
            state.append_history(&request, None, &r);
        }
        assert_eq!(state.doc.history.len(), MAX_HISTORY_PER_REQUEST);
        assert!(state.doc.history[0].response_body_truncated);
        assert_eq!(
            state.doc.history[0].response_body.chars().count(),
            MAX_HISTORY_RESPONSE_BODY_CHARS
        );
        // 删除请求会清掉其历史。
        state.delete_request(&id);
        assert!(state.doc.history.is_empty());
    }

    #[test]
    fn imported_url_stays_private_in_review_and_search() {
        let db = memory_db();
        let mut state = HttpState::load(None).unwrap();
        let url = "https://example.com/orders?key=query-marker#fragment-marker";
        let item = format::parse_curl(&format!("curl '{url}' -d 'body-marker'")).unwrap();
        assert_eq!(state.add_requests(DEFAULT_COLLECTION_ID, &[item]), 1);
        state.save(&db).unwrap();
        let raw = storage::read_document(&db, storage::KEY_HTTP_COLLECTIONS).unwrap();
        let state = HttpState::load(raw.as_deref()).unwrap();
        let request = &state.doc.requests[0];
        let draft = state.review(&request.id).unwrap();
        assert!(draft.contains("请求：POST https://example.com/orders"));
        assert!(!draft.contains("-marker"), "复核草稿带入私有字段");
        assert!(state.search("-marker").is_empty());
        let hits = state.search("orders");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].2, "POST https://example.com/orders");
        assert_eq!(request.url, url);
        assert_eq!(request.body.content, "body-marker");
        let resolved = resolve_request(request, None).unwrap();
        assert_eq!(resolved.url, url);
        assert_eq!(resolved.body, "body-marker");

        let mut edited = request.clone();
        edited.url = "https://user-marker@demo.invalid/users/@me".into();
        assert_eq!(edited.public_labels(), ("demo.invalid/users/@me", "demo.invalid/users/@me"));
        edited.name = "订单 #1".into();
        assert_eq!(edited.public_labels().0, "订单 #1");
    }

    #[test]
    fn review_redacts_sensitive_headers_and_auth() {
        let mut state = HttpState::load(None).unwrap();
        let id = state
            .save_request_draft(&RequestDraft {
                id: None,
                collection_id: DEFAULT_COLLECTION_ID.into(),
                name: "密钥请求".into(),
                method: "GET".into(),
                url: "https://example.com?key=query-secret".into(),
                headers_text: "Authorization: Bearer top-secret\nX-Trace: ok".into(),
                auth_type: "bearer".into(),
                auth_token: "my-token".into(),
                ..Default::default()
            })
            .unwrap();
        let review = state.review(&id).unwrap();
        assert!(review.contains("X-Trace: ok"));
        assert!(!review.contains("query-secret"));
        assert!(!review.contains("top-secret"));
        assert!(!review.contains("my-token"));
        assert!(review.contains("***REDACTED***"));
    }

    fn spawn_test_server(accepts: usize) -> String {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().expect("local addr");
        std::thread::spawn(move || {
            for index in 0..accepts {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let mut buffer = [0u8; 4096];
                let _ = stream.read(&mut buffer);
                let body = format!("hello-doggy-{index}");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        format!("http://{addr}/ping")
    }

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().expect("open memory db");
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .expect("create table");
        db
    }

    #[test]
    fn runner_executes_single_request_in_background() {
        use std::time::{Duration, Instant};
        let url = spawn_test_server(1);
        let mut state = HttpState::load(None).unwrap();
        let id = state
            .save_request_draft(&RequestDraft {
                id: None,
                collection_id: DEFAULT_COLLECTION_ID.into(),
                name: "本地测试".into(),
                method: "GET".into(),
                url,
                ..Default::default()
            })
            .unwrap();
        let request = state.find_request(&id).unwrap().clone();
        assert!(state.runner.start_single(Waker::new(|| {}), request, None, Some(5000)));
        // 同一时刻只允许一个任务，重复提交会被拒绝。
        assert!(!state.runner.start_single(
            Waker::new(|| {}),
            state.find_request(&id).unwrap().clone(),
            None,
            Some(5000)
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.runner.is_running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!state.runner.is_running(), "后台任务应在超时前结束");
        let (outcome, error) = state.runner.take();
        assert!(error.is_none(), "后台任务不应报错：{error:?}");
        let outcome = outcome.expect("应有执行结果");
        let (ok, message) = state.apply_outcome(outcome);
        assert!(ok && message.contains("200"), "{message}");
        assert_eq!(state.doc.history.len(), 1);
        let record = &state.doc.history[0];
        assert_eq!(record.status, 200);
        assert!(record.ok);
        assert_eq!(record.response_body, "hello-doggy-0");
        assert_eq!(record.request_name, "本地测试");
        // 历史落库并可按文档键重新加载。
        let db = memory_db();
        state.save(&db).unwrap();
        let payload = storage::read_document(&db, storage::KEY_HTTP_COLLECTIONS)
            .unwrap()
            .unwrap();
        let reloaded = HttpState::load(Some(&payload)).unwrap();
        assert_eq!(reloaded.doc.history.len(), 1);
        assert_eq!(reloaded.doc.history[0].response_body, "hello-doggy-0");
    }

    #[test]
    fn runner_batch_executes_sequentially_and_records_each_history() {
        use std::time::{Duration, Instant};
        let url = spawn_test_server(2);
        let mut state = HttpState::load(None).unwrap();
        let mut requests = Vec::new();
        for index in 0..2 {
            let id = state
                .save_request_draft(&RequestDraft {
                    id: None,
                    collection_id: DEFAULT_COLLECTION_ID.into(),
                    name: format!("批量-{index}"),
                    method: "GET".into(),
                    url: url.clone(),
                    ..Default::default()
                })
                .unwrap();
            requests.push(state.find_request(&id).unwrap().clone());
        }
        assert!(state.runner.start_batch(
            Waker::new(|| {}),
            requests,
            None,
            Some(5000)
        ));
        let deadline = Instant::now() + Duration::from_secs(5);
        while state.runner.is_running() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let (outcome, error) = state.runner.take();
        assert!(error.is_none(), "{error:?}");
        let (ok, message) = state.apply_outcome(outcome.expect("批量结果"));
        assert!(ok && message.contains("成功 2 个"), "{message}");
        assert_eq!(state.doc.history.len(), 2);
        let bodies: Vec<&str> = state
            .doc
            .history
            .iter()
            .map(|item| item.response_body.as_str())
            .collect();
        assert!(bodies.contains(&"hello-doggy-0"));
        assert!(bodies.contains(&"hello-doggy-1"));
    }

    #[test]
    fn poll_preserves_completed_requests_when_batch_stops_or_storage_fails() {
        let db = memory_db();
        let mut state = HttpState::load(None).unwrap();
        let mut view = HttpUi::default();
        let url = spawn_test_server(2);
        let mut requests = Vec::new();
        for (name, url) in [("正常", url.as_str()), ("缺少环境", "{{host}}/ping")] {
            let id = state.save_request_draft(&RequestDraft {
                name: name.into(), url: url.into(), ..Default::default()
            }).unwrap();
            requests.push(state.find_request(&id).unwrap().clone());
        }
        state.save(&db).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let wake = Waker::new(move || { tx.send(()).unwrap(); });
        assert!(state.runner.start_batch(wake.clone(), requests.clone(), None, Some(5000)));
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        state.poll(&mut view, &db);
        assert_eq!(state.doc.history.len(), 1);
        assert_eq!(state.doc.history[0].response_body, "hello-doggy-0");
        let (ok, message) = view.status.take().unwrap();
        assert!(!ok && message.contains("第 2") && message.contains("URL"), "{message}");
        let before = serde_json::to_value(&state.doc).unwrap();
        db.execute_batch("PRAGMA query_only=ON").unwrap();
        assert!(state.runner.start_single(wake, requests[0].clone(), None, Some(5000)));
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert!(!state.runner.begin(), "上一条结果还没被界面接收");
        state.poll(&mut view, &db);
        assert!(serde_json::to_value(&state.doc).unwrap() == before, "未恢复写入前的历史");
        let (ok, message) = view.status.unwrap();
        assert!(!ok && message.contains("200") && message.contains("历史未保存"), "{message}");
        let saved = storage::read_document(&db, storage::KEY_HTTP_COLLECTIONS).unwrap().unwrap();
        assert!(serde_json::from_str::<serde_json::Value>(&saved).unwrap() == before);
    }

    #[test]
    fn execute_request_reports_connection_failure() {
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind free port");
        let addr = listener.local_addr().expect("addr");
        drop(listener);
        let request = HttpRequestRecord {
            id: "req-fail".into(),
            method: "GET".into(),
            url: format!("http://{addr}/never"),
            ..Default::default()
        };
        let result = exec::execute_request(&request, None, Some(1000)).expect("resolve ok");
        assert!(!result.ok);
        assert_eq!(result.status, 0);
        assert_eq!(result.status_text, "REQUEST_ERROR");
        assert!(result.error_message.is_some());
        assert!(result.body.is_empty());
    }

    #[test]
    fn execute_request_rejects_invalid_url_before_network() {
        let request = HttpRequestRecord {
            id: "req-bad".into(),
            method: "GET".into(),
            url: "ftp://example.com/file".into(),
            ..Default::default()
        };
        assert!(exec::execute_request(&request, None, None).is_err());
    }

    #[test]
    fn web_document_shape_round_trips() {
        let state = HttpState::load(None).unwrap();
        let value: Value = serde_json::to_value(&state.doc).unwrap();
        assert_eq!(value["version"], 1);
        assert!(value["collections"][0].get("createdAt").is_some());
        assert!(value.get("requests").is_some());
        assert!(value.get("environments").is_some());
        assert!(value.get("history").is_some());
    }
}
