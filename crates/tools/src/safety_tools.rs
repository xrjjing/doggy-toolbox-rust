//! MCP 配置只读校验 / 转换预览与技能包目录 / ZIP 安全检查。
//!
//! 两个工具都只读取用户明确选择的本地路径：不自动扫描、不写文件、不解压到磁盘、不执行脚本，
//! 也不输出 env / headers / 凭据值或文件正文。技能 ZIP 检查未引入额外解压依赖，
//! 因此只校验中央目录成员元数据与未压缩（Stored）的 `SKILL.md`，其余压缩条目内容不检查。

use cpui::{FileDialog, Ui};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

use crate::ui_kit::{self, Snapshot};

const MAX_MCP_FILE_BYTES: u64 = 512 * 1024;
const REDACTED_VALUE: &str = "<保留原值>";

const MAX_FILES: usize = 512;
const MAX_TOTAL_BYTES: u64 = 20 * 1024 * 1024;
const MAX_SKILL_DOC_BYTES: u64 = 512 * 1024;
const MAX_DEPTH: usize = 20;
const MAX_ZIP_ENTRIES: usize = 2048;
const MAX_ZIP_CENTRAL_BYTES: u64 = 4 * 1024 * 1024;
const MAX_ISSUES: usize = 64;

pub struct McpReport {
    pub passed: bool,
    pub validation: String,
    pub conversion: String,
    pub extra: String,
}

pub struct SkillReport {
    pub passed: bool,
    pub output: String,
    pub extra: String,
}

#[derive(Default)]
pub struct State {
    pub mcp: McpState,
    pub skill: SkillState,
}

#[derive(Default)]
pub struct McpState {
    pub path: String,
    pub validation: String,
    pub conversion: String,
    pub extra: String,
    pub error: Option<String>,
    pending: Option<Receiver<Result<McpReport, String>>>,
}

#[derive(Default)]
pub struct SkillState {
    pub path: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    pending: Option<Receiver<Result<SkillReport, String>>>,
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "mcp-config" => Snapshot {
            input: state.mcp.path.clone(),
            output: state.mcp.conversion.clone(),
            extra: state.mcp.validation.clone(),
        },
        "skill-check" => Snapshot {
            input: state.skill.path.clone(),
            output: state.skill.output.clone(),
            extra: state.skill.extra.clone(),
        },
        _ => Snapshot::default(),
    }
}

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "mcp-config" => ui_mcp(ui, &mut state.mcp),
        "skill-check" => ui_skill(ui, &mut state.skill),
        _ => {}
    }
}

fn poll_mcp(ui: &mut Ui<'_>, state: &mut McpState) {
    let Some(receiver) = state.pending.as_ref() else {
        return;
    };
    match receiver.try_recv() {
        Ok(Ok(report)) => {
            state.pending = None;
            state.validation = report.validation;
            state.conversion = report.conversion;
            state.extra = if report.passed {
                report.extra
            } else {
                format!("{}（结果见上方校验结果）", report.extra)
            };
            state.error = None;
        }
        Ok(Err(error)) => {
            state.pending = None;
            state.validation.clear();
            state.conversion.clear();
            state.extra.clear();
            state.error = Some(error);
        }
        Err(TryRecvError::Empty) => ui.request_repaint_after(Duration::from_millis(60)),
        Err(TryRecvError::Disconnected) => {
            state.pending = None;
            state.validation.clear();
            state.conversion.clear();
            state.extra.clear();
            state.error = Some("检查任务异常终止".into());
        }
    }
}

fn poll_skill(ui: &mut Ui<'_>, state: &mut SkillState) {
    let Some(receiver) = state.pending.as_ref() else {
        return;
    };
    match receiver.try_recv() {
        Ok(Ok(report)) => {
            state.pending = None;
            state.output = report.output;
            state.extra = if report.passed {
                report.extra
            } else {
                format!("{}（结果见上方检查结果）", report.extra)
            };
            state.error = None;
        }
        Ok(Err(error)) => {
            state.pending = None;
            state.output.clear();
            state.extra.clear();
            state.error = Some(error);
        }
        Err(TryRecvError::Empty) => ui.request_repaint_after(Duration::from_millis(60)),
        Err(TryRecvError::Disconnected) => {
            state.pending = None;
            state.output.clear();
            state.extra.clear();
            state.error = Some("检查任务异常终止".into());
        }
    }
}

fn start_mcp(ui: &mut Ui<'_>, state: &mut McpState) {
    if state.pending.is_some() {
        return;
    }
    let path = state.path.trim().to_string();
    if path.is_empty() {
        state.validation.clear();
        state.conversion.clear();
        state.extra.clear();
        state.error = Some("请先选择或填写 MCP 配置文件路径".into());
        return;
    }
    state.validation.clear();
    state.conversion.clear();
    state.extra.clear();
    state.error = None;
    let (sender, receiver) = mpsc::channel();
    let waker = ui.waker();
    state.pending = Some(receiver);
    let path = PathBuf::from(path);
    std::thread::spawn(move || {
        let result = check_mcp_file(&path);
        if sender.send(result).is_ok() {
            waker.wake();
        }
    });
}

fn start_skill(ui: &mut Ui<'_>, state: &mut SkillState) {
    if state.pending.is_some() {
        return;
    }
    let path = state.path.trim().to_string();
    if path.is_empty() {
        state.output.clear();
        state.extra.clear();
        state.error = Some("请先选择或填写技能目录或 ZIP 压缩包路径".into());
        return;
    }
    state.output.clear();
    state.extra.clear();
    state.error = None;
    let (sender, receiver) = mpsc::channel();
    let waker = ui.waker();
    state.pending = Some(receiver);
    let path = PathBuf::from(path);
    std::thread::spawn(move || {
        let result = check_skill_path(&path);
        if sender.send(result).is_ok() {
            waker.wake();
        }
    });
}

fn ui_mcp(ui: &mut Ui<'_>, state: &mut McpState) {
    ui_kit::page(ui, "MCP 配置校验与转换", |ui| {
        poll_mcp(ui, state);
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            if ui.button("选择配置 JSON…").outline().clicked() {
                ui.show_file_dialog(
                    "mcp-config-file",
                    FileDialog::open_file().filter("MCP 配置 JSON", &["json"]),
                );
            }
            if ui.button("校验并预览").primary().clicked() {
                start_mcp(ui, state);
            }
            if state.pending.is_some() {
                ui.spinner();
                ui.text("正在检查…").text_sm().muted();
            }
            ui_kit::copy_button(ui, "复制转换预览", &state.conversion);
        });
        if let Some(paths) = ui.file_dialog_result("mcp-config-file").map(|paths| paths.to_vec())
            && let Some(path) = paths.first()
        {
            state.path = path.to_string_lossy().into_owned();
            start_mcp(ui, state);
        }
        ui_kit::input_line(ui, "配置文件", &mut state.path, "MCP 配置 JSON 文件路径");
        ui.text(
            "只读校验所选 JSON（Pi mcp.json / Claude --mcp-config 格式）：不自动扫描配置，不读取或显示 env / headers / 凭据值；转换预览只显示，不写文件。",
        )
        .text_sm()
        .muted();
        ui_kit::output_block(ui, "校验结果", &mut state.validation, 6);
        ui_kit::output_block(ui, "转换预览", &mut state.conversion, 12);
        ui_kit::status(ui, state.error.as_deref(), &state.extra);
    });
}

fn ui_skill(ui: &mut Ui<'_>, state: &mut SkillState) {
    ui_kit::page(ui, "技能包安全检查", |ui| {
        poll_skill(ui, state);
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            if ui.button("选择目录…").outline().clicked() {
                ui.show_file_dialog("skill-dir", FileDialog::open_folder());
            }
            if ui.button("选择 ZIP…").outline().clicked() {
                ui.show_file_dialog(
                    "skill-zip",
                    FileDialog::open_file().filter("ZIP 压缩包", &["zip"]),
                );
            }
            if ui.button("检查技能包").primary().clicked() {
                start_skill(ui, state);
            }
            if state.pending.is_some() {
                ui.spinner();
                ui.text("正在检查…").text_sm().muted();
            }
            ui_kit::copy_button(ui, "复制检查结果", &state.output);
        });
        let chosen = ui
            .file_dialog_result("skill-dir")
            .or_else(|| ui.file_dialog_result("skill-zip"))
            .map(|paths| paths.to_vec());
        if let Some(paths) = chosen
            && let Some(path) = paths.first()
        {
            state.path = path.to_string_lossy().into_owned();
            start_skill(ui, state);
        }
        ui_kit::input_line(
            ui,
            "技能目录或压缩包",
            &mut state.path,
            "技能目录或 ZIP 压缩包路径",
        );
        ui.text(
            "只读检查：不自动扫描、不解压到磁盘、不执行脚本。当前构建未引入解压依赖，不支持 .tar / .tar.gz / .tgz / .7z / .rar；ZIP 仅校验成员元数据与未压缩的 SKILL.md，Deflate 条目内容不检查。",
        )
        .text_sm()
        .muted();
        ui_kit::output_block(ui, "检查结果", &mut state.output, 10);
        ui_kit::status(ui, state.error.as_deref(), &state.extra);
    });
}

// ===================== MCP 配置校验与转换 =====================

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransportKind {
    Stdio,
    Http,
    Sse,
}

struct McpServer {
    name: String,
    kind: TransportKind,
    command: Option<String>,
    args: Vec<String>,
    env_keys: Vec<String>,
    cwd: Option<String>,
    url: Option<String>,
    header_keys: Vec<String>,
    dropped_fields: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetAgent {
    Pi,
    Claude,
    Codex,
}

fn printable(text: &str, limit: usize) -> String {
    let mut out = String::new();
    for ch in text.chars().take(limit) {
        if ch.is_control() {
            out.push('?');
        } else {
            out.push(ch);
        }
    }
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}

fn is_server_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn path_for(name: &str, field: Option<&str>) -> String {
    let base = if is_server_name(name) {
        format!("mcpServers.{name}")
    } else {
        format!("mcpServers[{}]", printable(name, 48))
    };
    match field {
        Some(field) => format!("{base}.{}", printable(field, 48)),
        None => base,
    }
}

fn looks_secret(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("bearer ")
        || lower.starts_with("sk-")
        || lower.starts_with("ghp_")
        || lower.contains("api_key")
        || lower.contains("api-key")
        || lower.contains("apikey")
        || lower.contains("password")
        || lower.contains("secret")
        || lower.contains("token")
        || lower.contains("authorization")
        || (text.contains("://")
            && text
                .split("://")
                .nth(1)
                .and_then(|rest| rest.split('/').next())
                .is_some_and(|authority| authority.contains('@')))
}

fn is_secret_flag(arg: &str) -> bool {
    let trimmed = arg.trim_start_matches('-').to_ascii_lowercase();
    matches!(
        trimmed.as_str(),
        "token" | "api-key" | "apikey" | "key" | "password" | "secret" | "authorization" | "client-secret"
    ) || trimmed.ends_with("-token")
        || trimmed.ends_with("-key")
        || trimmed.ends_with("-secret")
        || trimmed.ends_with("-password")
}

fn redact_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            out.push("<疑似凭据，未显示>".into());
            redact_next = false;
            continue;
        }
        if looks_secret(arg) {
            out.push("<疑似凭据，未显示>".into());
        } else {
            out.push(arg.clone());
        }
        if is_secret_flag(arg) {
            redact_next = true;
        }
    }
    out
}

fn display_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(parsed) => {
            if !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.query().is_some()
                || parsed.fragment().is_some()
            {
                "<URL 含查询参数或凭据，未显示>".to_string()
            } else {
                raw.to_string()
            }
        }
        Err(_) => "<URL 无法显示>".to_string(),
    }
}

fn string_map_keys(value: &Value, path: &str, field: &str, errors: &mut Vec<String>) -> Option<Vec<String>> {
    let Some(map) = value.as_object() else {
        errors.push(format!("{path}：{field} 必须是键值均为字符串的对象"));
        return None;
    };
    let mut keys = Vec::new();
    for (key, value) in map {
        if value.is_string() {
            keys.push(key.clone());
        } else {
            errors.push(format!(
                "{path}.{}：{field} 的值必须是字符串",
                printable(key, 48)
            ));
        }
    }
    Some(keys)
}

fn failed_mcp(issue: impl Into<String>) -> McpReport {
    McpReport {
        passed: false,
        validation: format!("校验未通过：1 个问题\n- {}", issue.into()),
        conversion: "校验未通过，未生成转换预览。".into(),
        extra: "校验未通过：1 个问题".into(),
    }
}

pub fn check_mcp_file(path: &Path) -> Result<McpReport, String> {
    if path.as_os_str().is_empty() {
        return Err("请先选择 MCP 配置文件".into());
    }
    let meta = fs::metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "MCP 配置文件不存在".to_string()
        } else {
            format!("无法读取 MCP 配置文件：{error}")
        }
    })?;
    if !meta.is_file() {
        return Err("请选择 JSON 配置文件，而不是目录".into());
    }
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("json"))
    {
        return Err("仅支持 .json 配置文件（Codex config.toml 是 TOML，不支持直接读取）".into());
    }
    if meta.len() > MAX_MCP_FILE_BYTES {
        return Err("MCP 配置文件超过 512 KiB 上限".into());
    }
    let bytes = fs::read(path).map_err(|error| format!("无法读取 MCP 配置文件：{error}"))?;
    Ok(check_mcp_text(&bytes))
}

fn check_mcp_text(bytes: &[u8]) -> McpReport {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return failed_mcp("文件不是有效的 UTF-8 文本");
    };
    let text = text.trim_start_matches('\u{feff}');
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(error) => {
            return failed_mcp(format!(
                "JSON 解析失败（第 {} 行第 {} 列）",
                error.line(),
                error.column()
            ));
        }
    };
    let Some(root) = value.as_object() else {
        return failed_mcp("顶层必须是 JSON 对象");
    };
    let Some(servers_value) = root.get("mcpServers") else {
        let message = if root.contains_key("mcp_servers") {
            "顶层缺少 mcpServers 对象（检测到 mcp_servers：Codex 配置是 TOML，本工具只读取 mcpServers JSON）"
        } else {
            "顶层缺少 mcpServers 对象（Pi mcp.json / Claude --mcp-config 格式）"
        };
        return failed_mcp(message);
    };
    let Some(servers) = servers_value.as_object() else {
        return failed_mcp("mcpServers 必须是对象");
    };

    let mut errors = Vec::new();
    let mut parsed = Vec::new();
    for (name, raw) in servers {
        let base = path_for(name, None);
        if !is_server_name(name) {
            errors.push(format!(
                "{base}：服务名只能包含字母、数字、下划线和连字符（1–128 位）"
            ));
        }
        let Some(object) = raw.as_object() else {
            errors.push(format!("{base}：服务配置必须是对象"));
            continue;
        };
        let mut type_value: Option<String> = None;
        let command_seen = object.contains_key("command");
        let url_seen = object.contains_key("url");
        let mut command: Option<String> = None;
        let mut args: Vec<String> = Vec::new();
        let mut env_keys: Vec<String> = Vec::new();
        let mut cwd: Option<String> = None;
        let mut url_raw: Option<String> = None;
        let mut header_keys: Vec<String> = Vec::new();
        let mut dropped_fields: Vec<String> = Vec::new();
        let mut headers_seen = false;
        let mut http_headers_seen = false;
        for (field, value) in object {
            let field_path = path_for(name, Some(field));
            match field.as_str() {
                "type" => match value.as_str() {
                    Some(value)
                        if matches!(
                            value,
                            "stdio" | "http" | "streamable-http" | "streamable_http" | "sse"
                        ) =>
                    {
                        type_value = Some(value.to_string());
                    }
                    Some(_) => errors.push(format!(
                        "{field_path}：不支持的传输类型（只允许 stdio、http、streamable-http、sse）"
                    )),
                    None => errors.push(format!("{field_path}：type 必须是字符串")),
                },
                "command" => match value.as_str() {
                    Some(value)
                        if !value.trim().is_empty() && !value.chars().any(char::is_control) =>
                    {
                        command = Some(value.to_string());
                    }
                    _ => errors.push(format!(
                        "{field_path}：command 必须是非空字符串且不含控制字符"
                    )),
                },
                "args" => match value.as_array() {
                    Some(items) if items.iter().all(Value::is_string) => {
                        args = items
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect();
                    }
                    _ => errors.push(format!("{field_path}：args 必须是字符串数组")),
                },
                "env" => {
                    if let Some(keys) = string_map_keys(value, &field_path, "env", &mut errors) {
                        env_keys = keys;
                    }
                }
                "cwd" => match value.as_str() {
                    Some(value) if !value.trim().is_empty() => cwd = Some(value.to_string()),
                    _ => errors.push(format!("{field_path}：cwd 必须是非空字符串")),
                },
                "url" => match value.as_str() {
                    Some(value) if !value.trim().is_empty() => {
                        let valid = url::Url::parse(value).is_ok_and(|parsed| {
                            matches!(parsed.scheme(), "http" | "https")
                                && parsed.host_str().is_some()
                        });
                        if valid {
                            url_raw = Some(value.to_string());
                        } else {
                            errors.push(format!(
                                "{field_path}：需要 http 或 https 且包含主机名的 URL"
                            ));
                        }
                    }
                    _ => errors.push(format!("{field_path}：url 必须是非空字符串")),
                },
                "headers" => {
                    headers_seen = true;
                    if let Some(keys) = string_map_keys(value, &field_path, "headers", &mut errors) {
                        header_keys = keys;
                    }
                }
                "http_headers" => {
                    http_headers_seen = true;
                    if let Some(keys) =
                        string_map_keys(value, &field_path, "http_headers", &mut errors)
                    {
                        header_keys = keys;
                    }
                }
                "enabled" => {
                    if value.is_boolean() {
                        dropped_fields.push("enabled".into());
                    } else {
                        errors.push(format!("{field_path}：enabled 必须是布尔值"));
                    }
                }
                "description" => {
                    if value.is_string() {
                        dropped_fields.push("description".into());
                    } else {
                        errors.push(format!("{field_path}：description 必须是字符串"));
                    }
                }
                "timeout" => {
                    if value.as_f64().is_some_and(|value| value > 0.0) {
                        dropped_fields.push("timeout".into());
                    } else {
                        errors.push(format!("{field_path}：timeout 必须是正数"));
                    }
                }
                "protocol" => match value.as_str() {
                    Some("auto") | Some("2026-07-28") => dropped_fields.push("protocol".into()),
                    _ => errors.push(format!(
                        "{field_path}：protocol 必须是 auto 或 2026-07-28"
                    )),
                },
                "oauth" => errors.push(format!(
                    "{field_path}：凭据字段 oauth 不解析、不转换"
                )),
                _ => errors.push(format!("{field_path}：不支持的字段")),
            }
        }
        if headers_seen && http_headers_seen {
            errors.push(format!("{base}：headers 与 http_headers 不能同时存在"));
        }
        let has_command = command.is_some();
        let has_url = url_raw.is_some();
        if command_seen && url_seen {
            errors.push(format!("{base}：command 与 url 不能同时存在（stdio 或 HTTP 二选一）"));
        }
        if !command_seen && !url_seen {
            errors.push(format!("{base}：需要 command（stdio）或 url（Streamable HTTP）"));
        }
        let kind = match type_value.as_deref() {
            Some("stdio") => {
                if !has_command {
                    errors.push(format!("{}：type=stdio 需要 command", path_for(name, Some("type"))));
                }
                Some(TransportKind::Stdio)
            }
            Some(value @ ("http" | "streamable-http" | "streamable_http")) => {
                if !has_url {
                    errors.push(format!(
                        "{}：type={value} 需要 url",
                        path_for(name, Some("type"))
                    ));
                }
                Some(TransportKind::Http)
            }
            Some("sse") => {
                if !has_url {
                    errors.push(format!("{}：type=sse 需要 url", path_for(name, Some("type"))));
                }
                Some(TransportKind::Sse)
            }
            None if has_command && !has_url => Some(TransportKind::Stdio),
            None if has_url && !has_command => Some(TransportKind::Http),
            _ => None,
        };
        if let Some(kind) = kind {
            parsed.push(McpServer {
                name: name.clone(),
                kind,
                command: command.map(|value| {
                    if looks_secret(&value) {
                        "<疑似凭据，未显示>".to_string()
                    } else {
                        value
                    }
                }),
                args: redact_args(&args),
                env_keys,
                cwd,
                url: url_raw.as_deref().map(display_url),
                header_keys,
                dropped_fields,
            });
        }
    }

    if errors.is_empty() {
        let mut validation = format!("校验通过：{} 个服务", parsed.len());
        for server in &parsed {
            validation.push_str("\n- ");
            validation.push_str(&server_summary(server));
        }
        let conversion = build_mcp_conversion(&parsed);
        McpReport {
            passed: true,
            validation,
            conversion,
            extra: format!("只读校验完成：{} 个服务，未写入任何配置文件", parsed.len()),
        }
    } else {
        let mut validation = format!("校验未通过：{} 个问题", errors.len());
        for error in &errors {
            validation.push_str("\n- ");
            validation.push_str(error);
        }
        McpReport {
            passed: false,
            validation,
            conversion: "校验未通过，未生成转换预览。".into(),
            extra: format!("校验未通过：{} 个问题", errors.len()),
        }
    }
}

fn server_summary(server: &McpServer) -> String {
    let base = path_for(&server.name, None);
    match server.kind {
        TransportKind::Stdio => format!(
            "{base}：stdio（args {} 项，env {} 项{}）",
            server.args.len(),
            server.env_keys.len(),
            if server.cwd.is_some() { "，含 cwd" } else { "" }
        ),
        TransportKind::Http => format!(
            "{base}：Streamable HTTP（headers {} 项）",
            server.header_keys.len()
        ),
        TransportKind::Sse => format!(
            "{base}：旧 SSE（headers {} 项）",
            server.header_keys.len()
        ),
    }
}

fn build_mcp_conversion(servers: &[McpServer]) -> String {
    let sections = [
        target_section(TargetAgent::Pi, servers),
        target_section(TargetAgent::Claude, servers),
        target_section(TargetAgent::Codex, servers),
    ];
    format!(
        "{}\n\n说明：env / headers 值统一用「{REDACTED_VALUE}」占位，不显示原值；仅输出已核实的传输字段，未写入的字段在各目标下说明。",
        sections.join("\n\n")
    )
}

fn target_section(target: TargetAgent, servers: &[McpServer]) -> String {
    let heading = match target {
        TargetAgent::Pi => "目标 Pi（mcp.json）",
        TargetAgent::Claude => "目标 Claude（--mcp-config）",
        TargetAgent::Codex => "目标 Codex（config.toml）",
    };
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    let mut entries: Vec<&McpServer> = Vec::new();
    for server in servers {
        let incompatible = match (target, server.kind) {
            (TargetAgent::Pi, TransportKind::Sse) => Some(format!(
                "{}：旧 SSE 传输不受 Pi 支持（pi-mcp 1.11.0 拒绝 type=sse），请改用 Streamable HTTP",
                server.name
            )),
            (TargetAgent::Codex, TransportKind::Sse) => Some(format!(
                "{}：旧 SSE 传输不受 Codex 支持，Codex 需要 Streamable HTTP 或 stdio",
                server.name
            )),
            _ => None,
        };
        if let Some(error) = incompatible {
            errors.push(error);
            continue;
        }
        entries.push(server);
        let mut dropped = server.dropped_fields.clone();
        if server.cwd.is_some() && target != TargetAgent::Pi {
            dropped.push("cwd".into());
        }
        dropped.sort();
        dropped.dedup();
        if !dropped.is_empty() {
            notes.push(format!(
                "{} 未写入预览的字段：{}（仅输出已核实的传输字段）",
                server.name,
                dropped.join("、")
            ));
        }
    }
    let mut section = vec![heading.to_string()];
    if !entries.is_empty() {
        match target {
            TargetAgent::Pi | TargetAgent::Claude => {
                let mut map = Map::new();
                for server in &entries {
                    let (name, entry) = server.clone_for_target(target);
                    map.insert(name, entry);
                }
                let rendered = serde_json::to_string_pretty(&json!({ "mcpServers": map }))
                    .unwrap_or_else(|_| "{}".to_string());
                section.push(rendered);
            }
            TargetAgent::Codex => {
                let tables: Vec<String> = entries
                    .iter()
                    .map(|server| codex_toml_table(server))
                    .collect();
                section.push(tables.join("\n\n"));
            }
        }
    }
    if !errors.is_empty() {
        let mut block = String::from("无法转换：");
        for error in &errors {
            block.push_str("\n- ");
            block.push_str(error);
        }
        section.push(block);
    }
    for note in notes {
        section.push(format!("说明：{note}"));
    }
    section.join("\n")
}

impl McpServer {
    fn clone_for_target(&self, target: TargetAgent) -> (String, Value) {
        let mut map = Map::new();
        match self.kind {
            TransportKind::Stdio => {
                if let Some(command) = &self.command {
                    map.insert("command".into(), Value::String(command.clone()));
                }
                if !self.args.is_empty() {
                    map.insert(
                        "args".into(),
                        Value::Array(self.args.iter().cloned().map(Value::String).collect()),
                    );
                }
                if !self.env_keys.is_empty() {
                    let mut env = Map::new();
                    for key in &self.env_keys {
                        env.insert(key.clone(), Value::String(REDACTED_VALUE.into()));
                    }
                    map.insert("env".into(), Value::Object(env));
                }
                if target == TargetAgent::Pi
                    && let Some(cwd) = &self.cwd
                {
                    map.insert("cwd".into(), Value::String(cwd.clone()));
                }
            }
            TransportKind::Http | TransportKind::Sse => {
                let kind = if self.kind == TransportKind::Sse { "sse" } else { "http" };
                map.insert("type".into(), Value::String(kind.into()));
                if let Some(url) = &self.url {
                    map.insert("url".into(), Value::String(url.clone()));
                }
                if !self.header_keys.is_empty() {
                    let mut headers = Map::new();
                    for key in &self.header_keys {
                        headers.insert(key.clone(), Value::String(REDACTED_VALUE.into()));
                    }
                    map.insert("headers".into(), Value::Object(headers));
                }
            }
        }
        (self.name.clone(), Value::Object(map))
    }
}

fn toml_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04X}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn inline_table(keys: &[String]) -> String {
    keys.iter()
        .map(|key| format!("{} = {}", toml_string(key), toml_string(REDACTED_VALUE)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn codex_toml_table(server: &McpServer) -> String {
    let mut out = format!("[mcp_servers.{}]\n", server.name);
    match server.kind {
        TransportKind::Stdio => {
            out.push_str(&format!(
                "command = {}\n",
                toml_string(server.command.as_deref().unwrap_or(""))
            ));
            if !server.args.is_empty() {
                let args = server
                    .args
                    .iter()
                    .map(|arg| toml_string(arg))
                    .collect::<Vec<_>>()
                    .join(", ");
                out.push_str(&format!("args = [{args}]\n"));
            }
            if !server.env_keys.is_empty() {
                out.push_str(&format!("env = {{ {} }}\n", inline_table(&server.env_keys)));
            }
        }
        TransportKind::Http => {
            out.push_str(&format!(
                "url = {}\n",
                toml_string(server.url.as_deref().unwrap_or(""))
            ));
            if !server.header_keys.is_empty() {
                out.push_str(&format!(
                    "http_headers = {{ {} }}\n",
                    inline_table(&server.header_keys)
                ));
            }
        }
        TransportKind::Sse => {
            out.push_str("# 旧 SSE 传输不受 Codex 支持\n");
            return out.trim_end().to_string();
        }
    }
    out.trim_end().to_string()
}

// ===================== 技能包安全检查 =====================

struct SkillScan {
    kind: &'static str,
    file_count: usize,
    total_bytes: u64,
    executables: usize,
    errors: Vec<String>,
    warnings: Vec<String>,
    name: Option<String>,
    description_chars: usize,
    skill_md_found: bool,
    skill_md_bytes: Option<Vec<u8>>,
    seen: HashSet<String>,
    stopped: bool,
}

impl SkillScan {
    fn new(kind: &'static str) -> Self {
        Self {
            kind,
            file_count: 0,
            total_bytes: 0,
            executables: 0,
            errors: Vec::new(),
            warnings: Vec::new(),
            name: None,
            description_chars: 0,
            skill_md_found: false,
            skill_md_bytes: None,
            seen: HashSet::new(),
            stopped: false,
        }
    }

    fn add_error(&mut self, message: String) {
        if self.errors.len() < MAX_ISSUES {
            self.errors.push(message);
        } else if self.errors.len() == MAX_ISSUES {
            self.errors.push(format!("问题条目较多，只显示前 {MAX_ISSUES} 条"));
        }
    }

    fn add_warning(&mut self, message: String) {
        if self.warnings.len() < 32 {
            self.warnings.push(message);
        }
    }
}

fn is_reserved_device(name: &str) -> bool {
    matches!(name, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || ((name.starts_with("com") || name.starts_with("lpt"))
            && name.len() == 4
            && name.as_bytes()[3].is_ascii_digit())
}

fn safe_relative(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("空路径".into());
    }
    if value.starts_with('/') {
        return Err("绝对路径".into());
    }
    if value.contains('\\') {
        return Err("路径包含反斜杠".into());
    }
    if value.contains(':') {
        return Err("路径包含冒号".into());
    }
    if value
        .chars()
        .any(|ch| ch == '\0' || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*') || ch.is_control())
    {
        return Err("路径包含不允许的字符".into());
    }
    for part in value.split('/') {
        if part.is_empty() {
            return Err("路径含空段".into());
        }
        if part == "." || part == ".." {
            return Err(format!("路径穿越（不允许的路径段 {part}）"));
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err("路径段不能以点或空格结尾".into());
        }
        if part.len() > 255 {
            return Err("路径段超过 255 字节".into());
        }
        let stem = part.split('.').next().unwrap_or(part).to_ascii_lowercase();
        if is_reserved_device(&stem) {
            return Err("使用了 Windows 设备名".into());
        }
    }
    Ok(())
}

fn validate_skill_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("Skill 名称不合法：需为 1–64 位小写字母、数字和单个连字符，且不能以连字符开头或结尾");
    }
    if is_reserved_device(name) {
        return Err("Skill 名称使用了保留名");
    }
    Ok(())
}

fn unquote_yaml(value: &str) -> String {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        if bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
            return value[1..value.len() - 1]
                .replace("\\\"", "\"")
                .replace("\\\\", "\\");
        }
        if bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'' {
            return value[1..value.len() - 1].replace("''", "'");
        }
    }
    value.to_string()
}

// shortcut: 只解析单行 `name` / `description` frontmatter，不引入 YAML 解析依赖；需要多行 YAML 时再接入解析器。
fn parse_frontmatter(text: &str) -> Result<(String, String), String> {
    let normalized = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Err("SKILL.md 缺少 YAML frontmatter（--- 分隔）".into());
    };
    let Some(end) = rest
        .find("\n---\n")
        .or_else(|| rest.strip_suffix("\n---").map(str::len))
    else {
        return Err("SKILL.md frontmatter 缺少结束 ---".into());
    };
    let mut name = None;
    let mut description = None;
    for line in rest[..end].lines() {
        if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match key.trim() {
            "name" => name = Some(unquote_yaml(value.trim())),
            "description" => description = Some(unquote_yaml(value.trim())),
            _ => {}
        }
    }
    let name = name.ok_or_else(|| "SKILL.md frontmatter 缺少 name".to_string())?;
    let description =
        description.ok_or_else(|| "SKILL.md frontmatter 缺少 description".to_string())?;
    if description.trim().is_empty() || description.chars().count() > 1024 {
        return Err("description 必须为 1–1024 个字符".into());
    }
    Ok((name, description))
}

fn read_limited(path: &Path, limit: u64, label: &str) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|_| format!("无法读取 {label}"))?;
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("无法读取 {label}"))?;
    if bytes.len() as u64 > limit {
        return Err(format!("{label} 超过 {} KiB", limit / 1024));
    }
    Ok(bytes)
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(|rel| {
            rel.components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

fn scan_directory(root: &Path) -> SkillReport {
    let mut scan = SkillScan::new("目录");
    visit_directory(root, root, 0, &mut scan);
    finish_skill_scan(scan)
}

fn visit_directory(root: &Path, dir: &Path, depth: usize, scan: &mut SkillScan) {
    if scan.stopped {
        return;
    }
    if depth > MAX_DEPTH {
        let rel = relative_path(root, dir);
        scan.add_error(format!(
            "目录深度超过 {MAX_DEPTH} 层：{}",
            printable(&rel, 96)
        ));
        return;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => {
            let rel = relative_path(root, dir);
            scan.add_error(format!("无法读取目录：{}", printable(&rel, 96)));
            return;
        }
    };
    let mut items = Vec::new();
    for item in entries {
        match item {
            Ok(item) => items.push(item),
            Err(_) => {
                let rel = relative_path(root, dir);
                scan.add_error(format!("读取目录项失败：{}", printable(&rel, 96)));
            }
        }
    }
    items.sort_by_key(|item| item.file_name());
    for item in items {
        if scan.stopped {
            return;
        }
        let name_os = item.file_name();
        let Some(name) = name_os.to_str() else {
            let rel = relative_path(root, &item.path());
            scan.add_error(format!("文件名不是 UTF-8：{}", printable(&rel, 96)));
            continue;
        };
        if name == ".git" || name == ".DS_Store" {
            continue;
        }
        let path = item.path();
        let rel = relative_path(root, &path);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(_) => {
                scan.add_error(format!("无法读取属性：{}", printable(&rel, 96)));
                continue;
            }
        };
        if meta.file_type().is_symlink() {
            scan.add_error(format!("符号链接（未跟随）：{}", printable(&rel, 96)));
            continue;
        }
        if meta.is_dir() {
            if let Err(reason) = safe_relative(&rel) {
                scan.add_error(format!(
                    "不安全的路径（{reason}）：{}",
                    printable(&rel, 96)
                ));
                continue;
            }
            visit_directory(root, &path, depth + 1, scan);
            continue;
        }
        if !meta.is_file() {
            scan.add_error(format!(
                "不支持的文件类型（非普通文件）：{}",
                printable(&rel, 96)
            ));
            continue;
        }
        if let Err(reason) = safe_relative(&rel) {
            scan.add_error(format!(
                "不安全的路径（{reason}）：{}",
                printable(&rel, 96)
            ));
            continue;
        }
        if !scan.seen.insert(rel.to_lowercase()) {
            scan.add_error(format!("重复路径（忽略大小写）：{}", printable(&rel, 96)));
            continue;
        }
        scan.file_count += 1;
        if scan.file_count > MAX_FILES {
            scan.add_error(format!("文件数量超过 {MAX_FILES}"));
            scan.stopped = true;
            return;
        }
        scan.total_bytes = scan.total_bytes.saturating_add(meta.len());
        if scan.total_bytes > MAX_TOTAL_BYTES {
            scan.add_error(format!(
                "目录总大小超过 {} MiB",
                MAX_TOTAL_BYTES / 1024 / 1024
            ));
            scan.stopped = true;
            return;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 != 0 {
                scan.executables += 1;
            }
        }
        if rel == "SKILL.md" {
            scan.skill_md_found = true;
            if meta.len() > MAX_SKILL_DOC_BYTES {
                scan.add_error(format!(
                    "SKILL.md 超过 {} KiB",
                    MAX_SKILL_DOC_BYTES / 1024
                ));
            } else {
                match read_limited(&path, MAX_SKILL_DOC_BYTES, "SKILL.md") {
                    Ok(bytes) => scan.skill_md_bytes = Some(bytes),
                    Err(error) => scan.add_error(error),
                }
            }
        }
    }
}

struct ZipEntryInfo {
    name: String,
    is_dir: bool,
    method: u16,
    flags: u16,
    compressed: u64,
    uncompressed: u64,
    local_offset: u64,
    external: u32,
}

fn le_u16(data: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([data[offset], data[offset + 1]])
}

fn le_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    let mut index = tail.len() - 22;
    loop {
        if &tail[index..index + 4] == b"PK\x05\x06" {
            let comment = le_u16(tail, index + 20) as usize;
            if index + 22 + comment <= tail.len() {
                return Some(index);
            }
        }
        if index == 0 {
            break;
        }
        index -= 1;
    }
    None
}

fn check_zip(path: &Path) -> Result<SkillReport, String> {
    let meta = fs::metadata(path).map_err(|_| "无法读取 ZIP 文件".to_string())?;
    if meta.len() > MAX_TOTAL_BYTES {
        return Err(format!(
            "ZIP 超过 {} MiB 上限",
            MAX_TOTAL_BYTES / 1024 / 1024
        ));
    }
    let file_len = meta.len();
    if file_len < 22 {
        return Err("不是有效的 ZIP 归档（缺少结束记录）".into());
    }
    let mut file = File::open(path).map_err(|_| "无法读取 ZIP 文件".to_string())?;
    let tail_len = file_len.min(22 + 0xFFFF);
    let mut tail = vec![0u8; tail_len as usize];
    file.seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    file.read_exact(&mut tail)
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    let eocd = find_eocd(&tail).ok_or_else(|| "不是有效的 ZIP 归档（缺少结束记录）".to_string())?;
    let record = &tail[eocd..];
    let disk = le_u16(record, 4);
    let cd_disk = le_u16(record, 6);
    let entries_disk = le_u16(record, 8);
    let total_entries = le_u16(record, 10);
    let cd_size = le_u32(record, 12) as u64;
    let cd_offset = le_u32(record, 16) as u64;
    if disk != 0 || cd_disk != 0 || entries_disk != total_entries {
        return Err("不支持多磁盘 ZIP 归档".into());
    }
    if total_entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        return Err("暂不支持检查 ZIP64 归档".into());
    }
    if total_entries as usize > MAX_ZIP_ENTRIES {
        return Err(format!("ZIP 条目数超过上限 {MAX_ZIP_ENTRIES}"));
    }
    if cd_offset
        .checked_add(cd_size)
        .is_none_or(|end| end > file_len)
    {
        return Err("ZIP 中央目录越界".into());
    }
    if cd_size > MAX_ZIP_CENTRAL_BYTES {
        return Err("ZIP 中央目录过大，无法检查".into());
    }
    let mut central = vec![0u8; cd_size as usize];
    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    file.read_exact(&mut central)
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    let mut infos = Vec::with_capacity(total_entries as usize);
    let mut cursor = 0usize;
    for _ in 0..total_entries {
        if cursor + 46 > central.len() {
            return Err("ZIP 中央目录损坏".into());
        }
        if le_u32(&central, cursor) != 0x0201_4b50 {
            return Err("ZIP 中央目录签名不正确".into());
        }
        let flags = le_u16(&central, cursor + 8);
        let method = le_u16(&central, cursor + 10);
        let compressed = le_u32(&central, cursor + 20) as u64;
        let uncompressed = le_u32(&central, cursor + 24) as u64;
        let name_len = le_u16(&central, cursor + 28) as usize;
        let extra_len = le_u16(&central, cursor + 30) as usize;
        let comment_len = le_u16(&central, cursor + 32) as usize;
        let external = le_u32(&central, cursor + 38);
        let local_offset = le_u32(&central, cursor + 42) as u64;
        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let next = name_end
            .checked_add(extra_len)
            .and_then(|offset| offset.checked_add(comment_len))
            .ok_or_else(|| "ZIP 中央目录损坏".to_string())?;
        if next > central.len() {
            return Err("ZIP 中央目录损坏".into());
        }
        if compressed == 0xFFFF_FFFF || uncompressed == 0xFFFF_FFFF || local_offset == 0xFFFF_FFFF {
            return Err("暂不支持检查 ZIP64 条目".into());
        }
        let raw_name = &central[name_start..name_end];
        let name = std::str::from_utf8(raw_name)
            .map_err(|_| "ZIP 条目名不是有效 UTF-8，无法安全检查".to_string())?
            .to_string();
        infos.push(ZipEntryInfo {
            is_dir: name.ends_with('/'),
            name,
            method,
            flags,
            compressed,
            uncompressed,
            local_offset,
            external,
        });
        cursor = next;
    }

    let mut scan = SkillScan::new("ZIP");
    let mut files: Vec<&ZipEntryInfo> = Vec::new();
    let mut has_deflate = false;
    for info in &infos {
        let trimmed = info.name.trim_end_matches('/');
        if trimmed.is_empty() {
            scan.add_error(format!(
                "不安全的路径（根目录条目）：{}",
                printable(&info.name, 96)
            ));
            continue;
        }
        if let Err(reason) = safe_relative(trimmed) {
            scan.add_error(format!(
                "不安全的路径（{reason}）：{}",
                printable(&info.name, 96)
            ));
            continue;
        }
        if info.flags & 1 != 0 {
            scan.add_error(format!(
                "ZIP 条目已加密，无法检查：{}",
                printable(trimmed, 96)
            ));
        }
        let mode = (info.external >> 16) & 0o170000;
        if mode == 0o120000 {
            scan.add_error(format!(
                "ZIP 符号链接（不支持）：{}",
                printable(trimmed, 96)
            ));
        }
        if info.method != 0 && info.method != 8 {
            scan.add_error(format!(
                "不支持的 ZIP 压缩方式 {}：{}",
                info.method,
                printable(trimmed, 96)
            ));
        }
        if info.method == 8 {
            has_deflate = true;
        }
        if info.method == 0 && info.compressed != info.uncompressed {
            scan.add_error(format!(
                "ZIP 条目大小不一致：{}",
                printable(trimmed, 96)
            ));
        }
        if info.uncompressed > MAX_TOTAL_BYTES {
            scan.add_error(format!("ZIP 条目过大：{}", printable(trimmed, 96)));
            continue;
        }
        if info.is_dir {
            continue;
        }
        if !scan.seen.insert(trimmed.to_lowercase()) {
            scan.add_error(format!(
                "重复路径（忽略大小写）：{}",
                printable(trimmed, 96)
            ));
            continue;
        }
        scan.file_count += 1;
        if scan.file_count > MAX_FILES {
            scan.add_error(format!("文件数量超过 {MAX_FILES}"));
            scan.stopped = true;
            break;
        }
        scan.total_bytes = scan.total_bytes.saturating_add(info.uncompressed);
        if scan.total_bytes > MAX_TOTAL_BYTES {
            scan.add_error(format!(
                "ZIP 解压后总大小超过 {} MiB",
                MAX_TOTAL_BYTES / 1024 / 1024
            ));
            scan.stopped = true;
            break;
        }
        if mode != 0o120000 && ((info.external >> 16) & 0o111 != 0) {
            scan.executables += 1;
        }
        files.push(info);
    }
    if has_deflate {
        scan.add_warning("ZIP 含 Deflate 压缩条目，未解压到磁盘，仅校验成员元数据".into());
    }
    let skill_entry = if let Some(entry) = files.iter().find(|entry| entry.name == "SKILL.md") {
        Some(*entry)
    } else {
        let candidates: Vec<String> = files
            .iter()
            .filter_map(|entry| {
                let mut parts = entry.name.split('/');
                let first = parts.next()?;
                let second = parts.next()?;
                (second == "SKILL.md" && parts.next().is_none()).then(|| first.to_string())
            })
            .collect();
        if candidates.is_empty() {
            scan.add_error("缺少 SKILL.md".into());
            None
        } else if candidates.len() > 1 {
            scan.add_error("ZIP 需仅包含一个技能目录，发现多个 SKILL.md".into());
            None
        } else {
            let prefix = format!("{}/", candidates[0]);
            for entry in &files {
                if !entry.name.starts_with(&prefix) {
                    scan.add_error(format!(
                        "ZIP 含技能目录之外的条目：{}",
                        printable(&entry.name, 96)
                    ));
                }
            }
            files
                .iter()
                .find(|entry| entry.name == format!("{prefix}SKILL.md"))
                .copied()
        }
    };
    if let Some(entry) = skill_entry {
        scan.skill_md_found = true;
        if entry.uncompressed > MAX_SKILL_DOC_BYTES {
            scan.add_error(format!(
                "SKILL.md 超过 {} KiB",
                MAX_SKILL_DOC_BYTES / 1024
            ));
        } else if entry.method == 0 {
            match read_zip_stored(&mut file, entry, file_len) {
                Ok(bytes) => scan.skill_md_bytes = Some(bytes),
                Err(error) => scan.add_error(error),
            }
        } else if entry.method == 8 {
            scan.add_warning(
                "SKILL.md 使用 Deflate 压缩，未引入解压依赖，未检查其 frontmatter 与名称".into(),
            );
        }
    }
    Ok(finish_skill_scan(scan))
}

fn read_zip_stored(file: &mut File, entry: &ZipEntryInfo, file_len: u64) -> Result<Vec<u8>, String> {
    if entry
        .local_offset
        .checked_add(30)
        .is_none_or(|end| end > file_len)
    {
        return Err("ZIP 本地文件头越界".into());
    }
    file.seek(SeekFrom::Start(entry.local_offset))
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    let mut header = [0u8; 30];
    file.read_exact(&mut header)
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    if le_u32(&header, 0) != 0x0403_4b50 {
        return Err("ZIP 本地文件头签名不正确".into());
    }
    if le_u16(&header, 8) != entry.method {
        return Err("ZIP 本地文件头与中央目录不一致".into());
    }
    let name_len = le_u16(&header, 26) as u64;
    let extra_len = le_u16(&header, 28) as u64;
    let name_start = entry.local_offset + 30;
    let name_end = name_start
        .checked_add(name_len)
        .ok_or_else(|| "ZIP 本地文件头越界".to_string())?;
    let data_start = name_end
        .checked_add(extra_len)
        .ok_or_else(|| "ZIP 本地文件头越界".to_string())?;
    let data_end = data_start
        .checked_add(entry.uncompressed)
        .ok_or_else(|| "ZIP 条目数据越界".to_string())?;
    if data_end > file_len {
        return Err("ZIP 条目数据越界".into());
    }
    let mut local_name = vec![0u8; name_len as usize];
    file.seek(SeekFrom::Start(name_start))
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    file.read_exact(&mut local_name)
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    if local_name != entry.name.as_bytes() {
        return Err("ZIP 本地文件头与中央目录不一致".into());
    }
    file.seek(SeekFrom::Start(data_start))
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    let mut bytes = vec![0u8; entry.uncompressed as usize];
    file.read_exact(&mut bytes)
        .map_err(|_| "无法读取 ZIP 文件".to_string())?;
    Ok(bytes)
}

fn finish_skill_scan(mut scan: SkillScan) -> SkillReport {
    if !scan.skill_md_found {
        scan.add_error("缺少 SKILL.md".into());
    } else if let Some(bytes) = scan.skill_md_bytes.take() {
        match std::str::from_utf8(&bytes) {
            Ok(text) => match parse_frontmatter(text) {
                Ok((name, description)) => {
                    if let Err(error) = validate_skill_name(&name) {
                        scan.add_error(error.to_string());
                    } else {
                        scan.name = Some(name);
                        scan.description_chars = description.chars().count();
                    }
                }
                Err(error) => scan.add_error(error),
            },
            Err(_) => scan.add_error("SKILL.md 不是有效的 UTF-8 文本".into()),
        }
    }
    let mut lines = Vec::new();
    if !scan.errors.is_empty() {
        lines.push(format!("检查未通过：{} 个问题", scan.errors.len()));
    } else if !scan.warnings.is_empty() {
        lines.push("检查通过（有未检查项）".into());
    } else {
        lines.push("检查通过".into());
    }
    lines.push(format!("类型：{}", scan.kind));
    lines.push(format!(
        "文件数：{}，合计 {} 字节",
        scan.file_count, scan.total_bytes
    ));
    if let Some(name) = &scan.name {
        lines.push(format!(
            "Skill 名称：{name}（描述 {} 字）",
            scan.description_chars
        ));
    }
    if scan.executables > 0 {
        lines.push(format!("可执行文件：{} 个（不会执行）", scan.executables));
    }
    for warning in &scan.warnings {
        lines.push(format!("提示：{warning}"));
    }
    for error in &scan.errors {
        lines.push(format!("问题：{error}"));
    }
    SkillReport {
        passed: scan.errors.is_empty(),
        output: lines.join("\n"),
        extra: format!(
            "{} 只读检查：{} 个问题，{} 个提示",
            scan.kind,
            scan.errors.len(),
            scan.warnings.len()
        ),
    }
}

pub fn check_skill_path(path: &Path) -> Result<SkillReport, String> {
    if path.as_os_str().is_empty() {
        return Err("请先选择技能目录或 ZIP 压缩包".into());
    }
    let meta = fs::symlink_metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "路径不存在".to_string()
        } else {
            format!("无法读取路径：{error}")
        }
    })?;
    if meta.file_type().is_symlink() {
        return Err("选择的路径是符号链接，请选择原始目录或文件".into());
    }
    if meta.is_dir() {
        return Ok(scan_directory(path));
    }
    if meta.is_file() {
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ext == "zip" {
            return check_zip(path);
        }
        let shown = if ext.is_empty() {
            "无扩展名".to_string()
        } else {
            format!(".{ext}")
        };
        return Err(format!(
            "当前构建未引入解压依赖，仅支持目录与 ZIP 压缩包；不支持 {shown} 归档的内容检查（.tar / .tar.gz / .tgz / .7z / .rar 均不检查）"
        ));
    }
    Err("只支持目录或 ZIP 压缩包".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new(tag: &str) -> Self {
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "doggy-tools-safety-{tag}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self { path }
        }

        fn write(&self, rel: &str, content: &[u8]) -> PathBuf {
            let path = self.path.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(&path, content).unwrap();
            path
        }

        fn dir(&self, rel: &str) -> PathBuf {
            let path = self.path.join(rel);
            fs::create_dir_all(&path).unwrap();
            path
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[derive(Clone)]
    struct ZipEntry<'a> {
        name: &'a str,
        data: &'a [u8],
        method: u16,
        flags: u16,
        external: u32,
    }

    impl<'a> ZipEntry<'a> {
        fn file(name: &'a str, data: &'a [u8]) -> Self {
            Self { name, data, method: 0, flags: 0, external: 0o100644 << 16 }
        }

        fn executable(name: &'a str, data: &'a [u8]) -> Self {
            Self { name, data, method: 0, flags: 0, external: 0o100755 << 16 }
        }

        fn deflated(name: &'a str, data: &'a [u8]) -> Self {
            Self { name, data, method: 8, flags: 0, external: 0o100644 << 16 }
        }

        fn encrypted(name: &'a str, data: &'a [u8]) -> Self {
            Self { name, data, method: 0, flags: 1, external: 0o100644 << 16 }
        }

        fn symlink(name: &'a str, target: &'a [u8]) -> Self {
            Self { name, data: target, method: 0, flags: 0, external: 0o120777 << 16 }
        }
    }

    /// 手工构造真实 ZIP（本地头 + 中央目录 + 结束记录），避免为测试引入压缩依赖。
    fn build_zip(entries: &[ZipEntry<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut records = Vec::new();
        for entry in entries {
            let offset = out.len() as u32;
            let name = entry.name.as_bytes();
            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&entry.flags.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name);
            out.extend_from_slice(entry.data);
            records.push((offset, entry));
        }
        let cd_offset = out.len() as u32;
        for (offset, entry) in &records {
            let name = entry.name.as_bytes();
            out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            out.extend_from_slice(&0x031eu16.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&entry.flags.to_le_bytes());
            out.extend_from_slice(&entry.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(entry.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&entry.external.to_le_bytes());
            out.extend_from_slice(&offset.to_le_bytes());
            out.extend_from_slice(name);
        }
        let cd_size = out.len() as u32 - cd_offset;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(records.len() as u16).to_le_bytes());
        out.extend_from_slice(&(records.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    const VALID_SKILL_MD: &str =
        "---\nname: demo-skill\ndescription: 演示技能\n---\n\n# Demo\n";

    #[test]
    fn mcp_rejects_bad_json_and_non_json_format() {
        let root = TempRoot::new("mcp-bad-json");

        let bad = root.write("bad.json", b"{\"mcpServers\": {");
        let report = check_mcp_file(&bad).unwrap();
        assert!(!report.passed);
        assert!(report.validation.contains("JSON 解析失败"), "{}", report.validation);
        assert!(report.conversion.contains("未生成转换预览"));

        let toml = root.write("config.toml", b"[mcp_servers.demo]\ncommand = \"npx\"\n");
        let err = match check_mcp_file(&toml) {
            Ok(_) => panic!("非 JSON 文件应被拒绝"),
            Err(error) => error,
        };
        assert!(err.contains(".json"), "{err}");
        assert!(err.contains("TOML"), "{err}");

        let missing_servers = root.write("missing.json", b"{\"other\": 1}");
        let report = check_mcp_file(&missing_servers).unwrap();
        assert!(!report.passed);
        assert!(report.validation.contains("缺少 mcpServers"));

        let codex_shape = root.write("codex.json", b"{\"mcp_servers\": {}}");
        let report = check_mcp_file(&codex_shape).unwrap();
        assert!(!report.passed);
        assert!(report.validation.contains("mcp_servers"));
        assert!(report.validation.contains("TOML"));

        let not_object = root.write("array.json", b"[]");
        let report = check_mcp_file(&not_object).unwrap();
        assert!(!report.passed);
        assert!(report.validation.contains("顶层必须是 JSON 对象"));
    }

    #[test]
    fn mcp_rejects_invalid_fields_with_paths_and_never_leaks_secrets() {
        let root = TempRoot::new("mcp-invalid");
        let content = br#"{
          "mcpServers": {
            "bad name": {
              "command": "npx",
              "url": "ftp://example.com/mcp",
              "args": ["--token", "arg-secret-value", 1],
              "env": {"API_KEY": 42, "LEAK": "env-secret-value"},
              "headers": {"Authorization": "header-secret-value"},
              "oauth": {"clientSecret": "oauth-secret-value"},
              "foo": "bar"
            },
            "mismatch": {"type": "stdio", "url": "https://example.com/mcp"},
            "bad_headers": {"url": "https://example.com/mcp", "headers": {"Accept": 1}, "http_headers": {"X": "y"}},
            "bad_flags": {"command": "npx", "enabled": "yes", "timeout": -1, "protocol": "v1"}
          }
        }"#;
        let path = root.write("invalid.json", content);
        let report = check_mcp_file(&path).unwrap();
        assert!(!report.passed);
        for expected in [
            "服务名只能包含",
            "command 与 url 不能同时存在",
            "args 必须是字符串数组",
            "env.API_KEY",
            "header",
            "凭据字段",
            "不支持的字段",
            "type=stdio 需要 command",
            "headers 的值必须是字符串",
            "headers 与 http_headers 不能同时存在",
            "enabled 必须是布尔值",
            "timeout 必须是正数",
            "protocol 必须是 auto 或 2026-07-28",
        ] {
            assert!(
                report.validation.contains(expected),
                "缺少校验错误 {expected:?}：\n{}",
                report.validation
            );
        }
        for secret in [
            "env-secret-value",
            "header-secret-value",
            "oauth-secret-value",
            "arg-secret-value",
            "ftp://example.com/mcp",
        ] {
            assert!(!report.validation.contains(secret), "校验输出泄露 {secret}");
            assert!(!report.conversion.contains(secret), "转换输出泄露 {secret}");
        }
    }

    #[test]
    fn mcp_valid_stdio_converts_for_all_targets_without_secret_values() {
        let root = TempRoot::new("mcp-stdio");
        let content = br#"{
          "mcpServers": {
            "demo": {
              "command": "npx",
              "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
              "env": {"API_KEY": "s3cr3t-env-value"},
              "description": "demo server"
            }
          }
        }"#;
        let path = root.write("mcp.json", content);
        let report = check_mcp_file(&path).unwrap();
        assert!(report.passed, "{}", report.validation);
        assert!(report.validation.contains("校验通过"));
        assert!(report.validation.contains("mcpServers.demo"));
        assert!(report.validation.contains("stdio"));
        assert!(!report.validation.contains("s3cr3t-env-value"));
        for expected in [
            "目标 Pi（mcp.json）",
            "目标 Claude（--mcp-config）",
            "目标 Codex（config.toml）",
            "\"command\": \"npx\"",
            "\"<保留原值>\"",
            "[mcp_servers.demo]",
            "command = \"npx\"",
            "description",
        ] {
            assert!(report.conversion.contains(expected), "缺少转换内容 {expected:?}：\n{}", report.conversion);
        }
        assert!(!report.conversion.contains("s3cr3t-env-value"));
    }

    #[test]
    fn mcp_http_and_sse_conversion_respects_verified_compatibility() {
        let root = TempRoot::new("mcp-http");
        let content = br#"{
          "mcpServers": {
            "docs": {
              "type": "http",
              "url": "https://example.com/mcp",
              "headers": {"Authorization": "Bearer header-secret-value"}
            },
            "secret_url": {
              "url": "https://example.com/mcp?token=query-secret-value"
            },
            "legacy": {"type": "sse", "url": "https://example.com/sse"}
          }
        }"#;
        let path = root.write("http.json", content);
        let report = check_mcp_file(&path).unwrap();
        assert!(report.passed, "{}", report.validation);
        for expected in [
            "\"url\": \"https://example.com/mcp\"",
            "\"headers\"",
            "http_headers = {",
            "\"Authorization\" = \"<保留原值>\"",
            "未显示",
            "旧 SSE 传输不受 Pi 支持",
            "旧 SSE 传输不受 Codex 支持",
            "\"type\": \"sse\"",
        ] {
            assert!(report.conversion.contains(expected), "缺少 {expected:?}：\n{}", report.conversion);
        }
        for secret in ["header-secret-value", "query-secret-value"] {
            assert!(!report.conversion.contains(secret), "转换输出泄露 {secret}");
        }
    }

    #[test]
    fn mcp_path_boundaries_reject_missing_directory_and_large_file() {
        let root = TempRoot::new("mcp-paths");
        let missing = root.path.join("missing.json");
        let err = check_mcp_file(&missing).err().expect("缺失文件应报错");
        assert!(err.contains("不存在"), "{err}");

        let dir = root.dir("folder.json");
        let err = check_mcp_file(&dir).err().expect("目录应报错");
        assert!(err.contains("目录"), "{err}");

        let large = root.write("large.json", &vec![b' '; 512 * 1024 + 1]);
        let err = check_mcp_file(&large).err().expect("超限文件应报错");
        assert!(err.contains("512"), "{err}");

        let non_utf8 = root.write("binary.json", &[0xff, 0xfe, 0xfd]);
        let report = check_mcp_file(&non_utf8).unwrap();
        assert!(!report.passed);
        assert!(report.validation.contains("UTF-8"));
    }

    #[test]
    fn skill_valid_directory_passes_without_reading_env() {
        let root = TempRoot::new("skill-valid");
        root.write("SKILL.md", VALID_SKILL_MD.as_bytes());
        root.write("scripts/run.sh", b"#!/bin/sh\necho hi\n");
        root.write(".env", b"TOP_SECRET_ENV_VALUE=do-not-print\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = root.path.join("scripts/run.sh");
            let mut permissions = fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&script, permissions).unwrap();
        }
        let report = check_skill_path(&root.path).unwrap();
        assert!(report.passed, "{}", report.output);
        for expected in ["检查通过", "类型：目录", "文件数：3", "Skill 名称：demo-skill"] {
            assert!(report.output.contains(expected), "缺少 {expected:?}：\n{}", report.output);
        }
        #[cfg(unix)]
        assert!(report.output.contains("可执行文件：1"), "{}", report.output);
        assert!(!report.output.contains("TOP_SECRET_ENV_VALUE"));
        assert!(!report.output.contains("do-not-print"));
    }

    #[test]
    fn skill_directory_rejects_missing_skill_symlink_unsafe_names_and_bad_frontmatter() {
        let root = TempRoot::new("skill-bad-dir");
        let empty = root.dir("empty");
        let report = check_skill_path(&empty).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("缺少 SKILL.md"), "{}", report.output);

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let linked = root.dir("linked");
            fs::write(linked.join("SKILL.md"), VALID_SKILL_MD).unwrap();
            fs::write(linked.join("target.txt"), b"SECRET_FILE_CONTENT").unwrap();
            symlink(linked.join("target.txt"), linked.join("link.txt")).unwrap();
            let report = check_skill_path(&linked).unwrap();
            assert!(!report.passed);
            assert!(report.output.contains("符号链接"), "{}", report.output);
            assert!(report.output.contains("未跟随"), "{}", report.output);
            assert!(!report.output.contains("SECRET_FILE_CONTENT"));

            let weird = root.dir("weird");
            fs::write(weird.join("SKILL.md"), VALID_SKILL_MD).unwrap();
            fs::write(weird.join("bad\\name.txt"), b"x").unwrap();
            fs::write(weird.join("CON.txt"), b"x").unwrap();
            let report = check_skill_path(&weird).unwrap();
            assert!(!report.passed);
            assert!(report.output.contains("不安全的路径"), "{}", report.output);
            assert!(report.output.contains("Windows 设备名"), "{}", report.output);
        }

        let bad_name = root.dir("bad-name");
        fs::write(
            bad_name.join("SKILL.md"),
            "---\nname: Bad_Name\ndescription: ok\n---\n",
        )
        .unwrap();
        let report = check_skill_path(&bad_name).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("Skill 名称不合法"), "{}", report.output);

        let no_desc = root.dir("no-desc");
        fs::write(no_desc.join("SKILL.md"), "---\nname: demo-skill\n---\n").unwrap();
        let report = check_skill_path(&no_desc).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("description"), "{}", report.output);

        let no_front = root.dir("no-front");
        fs::write(no_front.join("SKILL.md"), "# 没有 frontmatter\n").unwrap();
        let report = check_skill_path(&no_front).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("frontmatter"), "{}", report.output);
    }

    #[test]
    fn skill_directory_enforces_depth_and_size_limits() {
        let root = TempRoot::new("skill-limits");
        let deep = root.dir("deep");
        fs::write(deep.join("SKILL.md"), VALID_SKILL_MD).unwrap();
        let mut dir = deep.clone();
        for index in 0..22 {
            dir = dir.join(format!("d{index}"));
        }
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("leaf.txt"), b"x").unwrap();
        let report = check_skill_path(&deep).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("目录深度超过 20 层"), "{}", report.output);

        let huge = root.dir("huge");
        let mut doc = VALID_SKILL_MD.as_bytes().to_vec();
        doc.resize(512 * 1024 + 1, b'x');
        fs::write(huge.join("SKILL.md"), doc).unwrap();
        let report = check_skill_path(&huge).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("SKILL.md 超过 512 KiB"), "{}", report.output);
    }

    #[test]
    fn skill_zip_valid_stored_and_wrapper_entries_pass() {
        let root = TempRoot::new("skill-zip-valid");
        let zip = build_zip(&[
            ZipEntry::file("SKILL.md", VALID_SKILL_MD.as_bytes()),
            ZipEntry::executable("scripts/run.sh", b"echo hi"),
        ]);
        let path = root.write("skill.zip", &zip);
        let report = check_skill_path(&path).unwrap();
        assert!(report.passed, "{}", report.output);
        for expected in ["检查通过", "类型：ZIP", "文件数：2", "Skill 名称：demo-skill", "可执行文件：1"] {
            assert!(report.output.contains(expected), "缺少 {expected:?}：\n{}", report.output);
        }

        let wrapped = build_zip(&[ZipEntry::file(
            "demo-skill/SKILL.md",
            VALID_SKILL_MD.as_bytes(),
        )]);
        let path = root.write("wrapped.zip", &wrapped);
        let report = check_skill_path(&path).unwrap();
        assert!(report.passed, "{}", report.output);
        assert!(report.output.contains("Skill 名称：demo-skill"));
    }

    #[test]
    fn skill_zip_rejects_traversal_absolute_symlink_duplicate_encrypted_and_limits() {
        let root = TempRoot::new("skill-zip-bad");
        let zip = build_zip(&[
            ZipEntry::file("SKILL.md", VALID_SKILL_MD.as_bytes()),
            ZipEntry::file("../evil.txt", b"x"),
            ZipEntry::file("/abs/path.txt", b"x"),
            ZipEntry::symlink("link", b"/etc/passwd"),
            ZipEntry::file("A.txt", b"x"),
            ZipEntry::file("a.txt", b"x"),
            ZipEntry::encrypted("secret.txt", b"x"),
        ]);
        let path = root.write("bad.zip", &zip);
        let report = check_skill_path(&path).unwrap();
        assert!(!report.passed);
        for expected in ["路径穿越", "绝对路径", "符号链接", "重复路径", "加密"] {
            assert!(report.output.contains(expected), "缺少 {expected:?}：\n{}", report.output);
        }

        let mut entries = vec![ZipEntry::file("SKILL.md", VALID_SKILL_MD.as_bytes())];
        let names: Vec<String> = (0..513).map(|index| format!("files/f{index:03}.txt")).collect();
        for name in &names {
            entries.push(ZipEntry::file(name, b"x"));
        }
        let too_many = build_zip(&entries);
        let path = root.write("too-many.zip", &too_many);
        let report = check_skill_path(&path).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("文件数量超过 512"), "{}", report.output);

        let missing_skill = build_zip(&[ZipEntry::file("README.md", b"x")]);
        let path = root.write("missing-skill.zip", &missing_skill);
        let report = check_skill_path(&path).unwrap();
        assert!(!report.passed);
        assert!(report.output.contains("缺少 SKILL.md"), "{}", report.output);
    }

    #[test]
    fn skill_zip_reports_deflated_skill_md_as_unchecked() {
        let root = TempRoot::new("skill-zip-deflated");
        let zip = build_zip(&[ZipEntry::deflated("SKILL.md", b"not-actually-inflated")]);
        let path = root.write("deflated.zip", &zip);
        let report = check_skill_path(&path).unwrap();
        assert!(report.passed, "{}", report.output);
        assert!(report.output.contains("有未检查项"), "{}", report.output);
        assert!(report.output.contains("Deflate"), "{}", report.output);
        assert!(report.output.contains("未检查"), "{}", report.output);
    }

    #[test]
    fn skill_unsupported_archives_rejected_with_clear_format_limits() {
        let root = TempRoot::new("skill-archives");
        for name in ["skill.tar", "skill.tar.gz", "skill.tgz", "skill.7z", "skill.rar"] {
            let path = root.write(name, b"unsupported archive bytes");
            let err = check_skill_path(&path).err().expect("不支持的归档格式应报错");
            assert!(err.contains("仅支持目录与 ZIP"), "{name}: {err}");
            assert!(err.contains("解压依赖"), "{name}: {err}");
        }
        let broken = root.write("broken.zip", b"not a zip archive");
        let err = check_skill_path(&broken).err().expect("损坏 ZIP 应报错");
        assert!(err.contains("ZIP"), "{err}");
    }
}
