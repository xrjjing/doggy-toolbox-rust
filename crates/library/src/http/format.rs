//! HTTP 格式转换：cURL / HTTPie / 多语言代码片段 / Postman / OpenAPI / Apifox。
//!
//! 对应 Web 版 `renderer/src/features/http/http-format-converters.ts` 的核心能力：
//! 导入把外部格式归一成 `NewHttpRequest`，导出把内部请求/集合投影成可分享文本。
//! 导出第三方文档时对敏感请求头做脱敏，避免把真实密钥写进可分享文件。

use serde_json::{Map, Value, json};
use url::Url;

use crate::http::{
    HTTP_METHODS, HttpAuth, HttpBody, HttpCollection, HttpKeyValue, HttpRequestRecord,
    NewHttpRequest, normalize_method,
};
use crate::util::new_id;

const POSTMAN_SCHEMA_URL: &str =
    "https://schema.getpostman.com/json/collection/v2.1.0/collection.json";
const OPENAPI_VERSION: &str = "3.0.3";

/// 导出第三方文档时需要脱敏的请求头名称（小写）。
const SENSITIVE_HEADERS: [&str; 10] = [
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

fn new_kv(key: &str, value: &str) -> HttpKeyValue {
    HttpKeyValue {
        id: new_id("kv"),
        key: key.to_string(),
        value: value.to_string(),
        enabled: true,
        description: String::new(),
    }
}

fn new_kv_with_description(key: &str, value: &str, description: &str) -> HttpKeyValue {
    HttpKeyValue {
        description: description.to_string(),
        ..new_kv(key, value)
    }
}

fn s(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

fn trimmed(value: &Value, key: &str) -> String {
    s(value, key).trim().to_string()
}

fn arr<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

fn stringify_value(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    }
}

fn parse_json_or_text(value: &str) -> Value {
    serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.to_string()))
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn enabled_key_values(values: &[HttpKeyValue]) -> Vec<HttpKeyValue> {
    values
        .iter()
        .filter(|item| item.enabled && (!item.key.trim().is_empty() || !item.value.trim().is_empty()))
        .cloned()
        .collect()
}

fn redacted_header_value(header: &HttpKeyValue) -> String {
    if SENSITIVE_HEADERS.contains(&header.key.trim().to_lowercase().as_str()) {
        "***REDACTED***".to_string()
    } else {
        header.value.clone()
    }
}

fn auth_header(auth: &HttpAuth) -> String {
    if auth.kind == "bearer" && !auth.token.is_empty() {
        return format!("Bearer {}", auth.token);
    }
    if auth.kind == "basic" {
        return format!("Basic {}:{}", auth.username, auth.password);
    }
    String::new()
}

fn effective_headers(request: &HttpRequestRecord) -> Vec<HttpKeyValue> {
    let mut headers = enabled_key_values(&request.headers);
    let auth = auth_header(&request.auth);
    if !auth.is_empty() {
        headers.push(new_kv("Authorization", &auth));
    }
    headers
}

fn effective_url(request: &HttpRequestRecord) -> String {
    let url = request.url.clone();
    let params = enabled_key_values(&request.params);
    if params.is_empty() {
        return url;
    }
    match build_effective_url(&url, &params) {
        Ok(value) => value,
        Err(_) => url,
    }
}

fn build_effective_url(url: &str, params: &[HttpKeyValue]) -> Result<String, String> {
    let mut parsed = Url::parse(url).map_err(|error| error.to_string())?;
    {
        let mut query = parsed.query_pairs_mut();
        for param in params {
            if param.key.is_empty() {
                continue;
            }
            query.append_pair(&param.key, &param.value);
        }
    }
    Ok(parsed.to_string())
}

fn json_like_body_text(request: &HttpRequestRecord) -> Option<String> {
    if request.body.content.is_empty() || request.body.kind != "json" {
        return None;
    }
    match serde_json::from_str::<Value>(&request.body.content) {
        Ok(value) => serde_json::to_string_pretty(&value).ok(),
        Err(_) => Some(request.body.content.clone()),
    }
}

fn body_content_for_export(request: &HttpRequestRecord) -> String {
    if request.body.kind == "none" {
        String::new()
    } else {
        request.body.content.clone()
    }
}

fn detect_body_type(headers: &[HttpKeyValue], body_content: &str) -> String {
    if body_content.is_empty() {
        return "none".to_string();
    }
    let content_type = headers
        .iter()
        .find(|header| header.key.eq_ignore_ascii_case("content-type"))
        .map(|header| header.value.to_lowercase())
        .unwrap_or_default();
    if content_type.contains("application/json") {
        return "json".to_string();
    }
    if content_type.contains("application/x-www-form-urlencoded") {
        return "form".to_string();
    }
    let trimmed = body_content.trim();
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        return "json".to_string();
    }
    "text".to_string()
}

fn parse_header(value: &str) -> HttpKeyValue {
    match value.split_once(':') {
        Some((key, rest)) => new_kv(key.trim(), rest.trim()),
        None => new_kv(value.trim(), ""),
    }
}

/// 轻量 shell 分词器，覆盖 cURL 命令的常见引号与反斜杠转义。
fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaping = false;
    for ch in input.trim().chars() {
        if escaping {
            current.push(ch);
            escaping = false;
            continue;
        }
        if ch == '\\' {
            escaping = true;
            continue;
        }
        if let Some(active_quote) = quote {
            if ch == active_quote {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if escaping {
        current.push('\\');
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// 解析 cURL 命令为请求草稿。
pub(crate) fn parse_curl(input: &str) -> Result<NewHttpRequest, String> {
    let normalized = input.replace("\\\r\n", " ").replace("\\\n", " ");
    let words = split_shell_words(&normalized);
    if words.first().map(String::as_str) != Some("curl") {
        return Err("当前只支持以 curl 开头的命令".to_string());
    }

    let mut method: Option<String> = None;
    let mut url = String::new();
    let mut body_content = String::new();
    let mut headers: Vec<HttpKeyValue> = Vec::new();
    let mut auth: Option<HttpAuth> = None;
    let mut index = 1usize;

    while index < words.len() {
        let word = words[index].as_str();
        let next = words.get(index + 1).map(String::as_str);
        if word == "-X" || word == "--request" {
            if let Some(value) = next {
                method = Some(normalize_method(value));
                index += 1;
            }
        } else if word.starts_with("-X") && word.len() > 2 {
            method = Some(normalize_method(&word[2..]));
        } else if word == "-H" || word == "--header" {
            if let Some(value) = next {
                headers.push(parse_header(value));
                index += 1;
            }
        } else if matches!(word, "-d" | "--data" | "--data-raw" | "--data-binary") {
            if let Some(value) = next {
                body_content = value.to_string();
                if method.is_none() {
                    method = Some("POST".to_string());
                }
                index += 1;
            }
        } else if let Some(value) = word
            .strip_prefix("--data-raw=")
            .or_else(|| word.strip_prefix("--data="))
        {
            body_content = value.to_string();
            if method.is_none() {
                method = Some("POST".to_string());
            }
        } else if word == "-u" || word == "--user" {
            if let Some(value) = next {
                let (username, password) = match value.split_once(':') {
                    Some((username, password)) => (username, password),
                    None => (value, ""),
                };
                auth = Some(HttpAuth {
                    kind: "basic".to_string(),
                    token: String::new(),
                    username: username.to_string(),
                    password: password.to_string(),
                });
                index += 1;
            }
        } else if word == "--url" {
            if let Some(value) = next {
                url = value.to_string();
                index += 1;
            }
        } else if !word.starts_with('-') && url.is_empty() {
            url = word.to_string();
        }
        index += 1;
    }

    if url.trim().is_empty() {
        return Err("cURL 命令缺少 URL".to_string());
    }
    let method = method.unwrap_or_else(|| "GET".to_string());
    let body_type = detect_body_type(&headers, &body_content);
    Ok(NewHttpRequest {
        name: format!("{method} {url}"),
        method,
        url,
        description: "从 cURL 命令导入".to_string(),
        headers,
        params: Vec::new(),
        body: HttpBody {
            kind: body_type,
            content: body_content,
        },
        auth: auth.unwrap_or_default(),
        tags: vec!["curl-import".to_string()],
    })
}

/// 导出为可复制执行的 cURL 命令。
pub(crate) fn export_request_as_curl(request: &HttpRequestRecord) -> String {
    let mut parts = vec![
        "curl".to_string(),
        "-X".to_string(),
        request.method.clone(),
        shell_quote(&request.url),
    ];
    for header in effective_headers(request) {
        parts.push("-H".to_string());
        parts.push(shell_quote(&format!("{}: {}", header.key, header.value)));
    }
    let body = body_content_for_export(request);
    if !body.is_empty() && !matches!(request.method.as_str(), "GET" | "HEAD") {
        parts.push("--data-raw".to_string());
        parts.push(shell_quote(&body));
    }
    parts.join(" ")
}

/// 导出为 HTTPie 命令。
pub(crate) fn export_request_as_httpie(request: &HttpRequestRecord) -> String {
    let mut parts = vec![
        "http".to_string(),
        request.method.clone(),
        shell_quote(&request.url),
    ];
    for header in effective_headers(request) {
        parts.push(shell_quote(&format!("{}:{}", header.key, header.value)));
    }
    let body = body_content_for_export(request);
    if !body.is_empty() && !matches!(request.method.as_str(), "GET" | "HEAD") {
        parts.push(shell_quote(&body));
    }
    parts.join(" ")
}

fn object_literal_from_headers(headers: &[HttpKeyValue], indent: &str) -> String {
    if headers.is_empty() {
        return "{}".to_string();
    }
    let lines: Vec<String> = headers
        .iter()
        .map(|header| {
            format!(
                "{indent}{}: {}",
                json_string(&header.key),
                json_string(&header.value)
            )
        })
        .collect();
    format!("{{\n{}\n}}", lines.join(",\n"))
}

fn body_expression_for_fetch(request: &HttpRequestRecord) -> String {
    if request.body.content.is_empty() || matches!(request.method.as_str(), "GET" | "HEAD") {
        return String::new();
    }
    if let Some(json_body) = json_like_body_text(request) {
        format!(",\n  body: JSON.stringify({json_body})")
    } else {
        format!(",\n  body: {}", json_string(&request.body.content))
    }
}

fn axios_data_expression(request: &HttpRequestRecord) -> String {
    if request.body.content.is_empty() || matches!(request.method.as_str(), "GET" | "HEAD") {
        return String::new();
    }
    if let Some(json_body) = json_like_body_text(request) {
        format!(",\n  data: {json_body}")
    } else {
        format!(",\n  data: {}", json_string(&request.body.content))
    }
}

fn python_data_block(request: &HttpRequestRecord) -> String {
    if request.body.content.is_empty() || matches!(request.method.as_str(), "GET" | "HEAD") {
        return String::new();
    }
    if let Some(json_body) = json_like_body_text(request) {
        format!("json={json_body}")
    } else {
        format!("data={}", json_string(&request.body.content))
    }
}

/// 生成多语言请求示例代码。`language` 支持 fetch/axios/python/node/php/go。
pub(crate) fn export_request_as_code_snippet(
    request: &HttpRequestRecord,
    language: &str,
) -> Result<String, String> {
    let url = effective_url(request);
    let headers = effective_headers(request);
    let code = match language {
        "fetch" => {
            let header_literal = object_literal_from_headers(&headers, "    ");
            format!(
                "const response = await fetch({}, {{\n  method: {},\n  headers: {}{}\n}})\n\nconst text = await response.text()\nconsole.log(response.status, text)",
                json_string(&url),
                json_string(&request.method),
                header_literal,
                body_expression_for_fetch(request)
            )
        }
        "axios" => {
            let header_literal = object_literal_from_headers(&headers, "    ");
            format!(
                "import axios from 'axios'\n\nconst response = await axios({{\n  method: {},\n  url: {},\n  headers: {}{}\n}})\n\nconsole.log(response.status, response.data)",
                json_string(&request.method.to_lowercase()),
                json_string(&url),
                header_literal,
                axios_data_expression(request)
            )
        }
        "python" => {
            let header_literal = object_literal_from_headers(&headers, "    ");
            let payload = python_data_block(request);
            let call = if payload.is_empty() {
                format!(
                    "response = requests.request({}, url, headers=headers)",
                    json_string(&request.method)
                )
            } else {
                format!(
                    "response = requests.request({}, url, headers=headers, {})",
                    json_string(&request.method),
                    payload
                )
            };
            format!(
                "import requests\n\nurl = {}\nheaders = {}\n\n{}\nprint(response.status_code)\nprint(response.text)",
                json_string(&url),
                header_literal,
                call
            )
        }
        "node" => {
            let body_block = if !request.body.content.is_empty()
                && !matches!(request.method.as_str(), "GET" | "HEAD")
            {
                if let Some(json_body) = json_like_body_text(request) {
                    format!(
                        "const payload = {json_body}\nconst body = JSON.stringify(payload)"
                    )
                } else {
                    format!(
                        "const rawBody = {}\nconst body = rawBody",
                        json_string(&request.body.content)
                    )
                }
            } else {
                String::new()
            };
            let write_line = if body_block.is_empty() {
                String::new()
            } else {
                "req.write(body)\n".to_string()
            };
            let body_block_line = if body_block.is_empty() {
                String::new()
            } else {
                format!("{body_block}\n")
            };
            format!(
                "import https from 'node:https'\n\nconst url = new URL({})\n{}const req = https.request(\n  {{\n    protocol: url.protocol,\n    hostname: url.hostname,\n    port: url.port || undefined,\n    path: `${{url.pathname}}${{url.search}}`,\n    method: {},\n    headers: {}\n  }},\n  (res) => {{\n    let data = ''\n    res.on('data', (chunk) => (data += chunk))\n    res.on('end', () => console.log(res.statusCode, data))\n  }}\n)\n\nreq.on('error', console.error)\n{}req.end()",
                json_string(&url),
                body_block_line,
                json_string(&request.method),
                object_literal_from_headers(&headers, "    "),
                write_line
            )
        }
        "php" => {
            let header_lines: Vec<String> = headers
                .iter()
                .map(|header| {
                    format!("    {}", json_string(&format!("{}: {}", header.key, header.value)))
                })
                .collect();
            let headers_array = if header_lines.is_empty() {
                "[]".to_string()
            } else {
                format!("[\n{}\n]", header_lines.join(",\n"))
            };
            let body_block = if request.body.content.is_empty()
                || matches!(request.method.as_str(), "GET" | "HEAD")
            {
                String::new()
            } else {
                let body_value = if let Some(json_body) = json_like_body_text(request) {
                    json_string(&json_body)
                } else {
                    json_string(&request.body.content)
                };
                format!("curl_setopt($ch, CURLOPT_POSTFIELDS, {body_value});\n")
            };
            format!(
                "<?php\n$ch = curl_init({});\n\ncurl_setopt_array($ch, [\n    CURLOPT_CUSTOMREQUEST => {},\n    CURLOPT_RETURNTRANSFER => true,\n    CURLOPT_HTTPHEADER => {},\n]);\n{}$response = curl_exec($ch);\n$status = curl_getinfo($ch, CURLINFO_HTTP_CODE);\ncurl_close($ch);\n\necho $status . PHP_EOL;\necho $response . PHP_EOL;",
                json_string(&url),
                json_string(&request.method),
                headers_array,
                body_block
            )
        }
        "go" => {
            let has_body = !request.body.content.is_empty()
                && !matches!(request.method.as_str(), "GET" | "HEAD");
            let body_reader = if !has_body {
                "nil".to_string()
            } else if let Some(json_body) = json_like_body_text(request) {
                format!(
                    "bytes.NewBuffer([]byte({}))",
                    json_string(&json_string(&json_body))
                )
            } else {
                format!("strings.NewReader({})", json_string(&request.body.content))
            };
            let mut imports = vec!["\"fmt\"", "\"io\"", "\"net/http\""];
            if body_reader.contains("bytes.NewBuffer") {
                imports.push("\"bytes\"");
            }
            if body_reader.contains("strings.NewReader") {
                imports.push("\"strings\"");
            }
            let import_lines: Vec<String> = imports
                .iter()
                .map(|item| format!("    {item}"))
                .collect();
            let header_lines: Vec<String> = headers
                .iter()
                .map(|header| {
                    format!(
                        "    req.Header.Set({}, {})",
                        json_string(&header.key),
                        json_string(&header.value)
                    )
                })
                .collect();
            format!(
                "package main\n\nimport (\n{}\n)\n\nfunc main() {{\n    req, err := http.NewRequest({}, {}, {})\n    if err != nil {{\n        panic(err)\n    }}\n{}\n    client := &http.Client{{}}\n    resp, err := client.Do(req)\n    if err != nil {{\n        panic(err)\n    }}\n    defer resp.Body.Close()\n\n    body, err := io.ReadAll(resp.Body)\n    if err != nil {{\n        panic(err)\n    }}\n\n    fmt.Println(resp.StatusCode)\n    fmt.Println(string(body))\n}}",
                import_lines.join("\n"),
                json_string(&request.method),
                json_string(&url),
                body_reader,
                header_lines.join("\n")
            )
        }
        other => return Err(format!("不支持的代码片段语言：{other}")),
    };
    Ok(code)
}

fn postman_url_to_string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(map)) => map
            .get("raw")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

fn collect_postman_items(items: &[Value], out: &mut Vec<Value>) {
    for item in items {
        if item.get("request").is_some() {
            out.push(item.clone());
        }
        let children = arr(item, "item");
        if !children.is_empty() {
            collect_postman_items(children, out);
        }
    }
}

fn postman_auth_to_request_auth(auth: Option<&Value>) -> HttpAuth {
    let Some(auth) = auth else {
        return HttpAuth::default();
    };
    let kind = s(auth, "type");
    let find_value = |key: &str, field: &str| -> String {
        arr(auth, key)
            .iter()
            .find(|item| s(item, "key") == field)
            .map(|item| s(item, "value"))
            .unwrap_or_default()
    };
    if kind == "bearer" {
        return HttpAuth {
            kind: "bearer".to_string(),
            token: find_value("bearer", "token"),
            username: String::new(),
            password: String::new(),
        };
    }
    if kind == "basic" {
        return HttpAuth {
            kind: "basic".to_string(),
            token: String::new(),
            username: find_value("basic", "username"),
            password: find_value("basic", "password"),
        };
    }
    HttpAuth::default()
}

/// 解析 Postman Collection v2.1 JSON。
pub(crate) fn parse_postman(input: &str) -> Result<Vec<NewHttpRequest>, String> {
    let parsed = crate::util::parse_json(input, "Postman 导入")?;
    if parsed.get("item").is_none() {
        return Err("Postman 文档缺少 item 字段".to_string());
    }
    let mut flat = Vec::new();
    collect_postman_items(arr(&parsed, "item"), &mut flat);
    if flat.is_empty() {
        return Err("Postman 文档中没有可导入的请求".to_string());
    }
    let mut requests = Vec::new();
    for item in flat {
        let request = item.get("request").cloned().unwrap_or(Value::Null);
        let headers: Vec<HttpKeyValue> = arr(&request, "header")
            .iter()
            .map(|header| HttpKeyValue {
                id: new_id("kv"),
                key: s(header, "key"),
                value: s(header, "value"),
                enabled: header.get("disabled").and_then(Value::as_bool) != Some(true),
                description: header
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
            .collect();
        let raw_body = request
            .get("body")
            .map(|body| s(body, "raw"))
            .unwrap_or_default();
        let form_body: String = request
            .get("body")
            .map(|body| {
                arr(body, "urlencoded")
                    .iter()
                    .filter(|entry| entry.get("disabled").and_then(Value::as_bool) != Some(true))
                    .map(|entry| {
                        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
                        serializer.append_pair(&s(entry, "key"), &s(entry, "value"));
                        serializer.finish()
                    })
                    .collect::<Vec<_>>()
                    .join("&")
            })
            .unwrap_or_default();
        let body_content = if raw_body.is_empty() {
            form_body
        } else {
            raw_body
        };
        let method = normalize_method(&s(&request, "method"));
        let url = postman_url_to_string(request.get("url"));
        let name = s(&item, "name");
        let description = request
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("从 Postman 导入")
            .to_string();
        requests.push(NewHttpRequest {
            name: if name.is_empty() {
                format!("{method} {url}")
            } else {
                name
            },
            method: method.clone(),
            url,
            description,
            body: HttpBody {
                kind: detect_body_type(&headers, &body_content),
                content: body_content,
            },
            headers,
            params: Vec::new(),
            auth: postman_auth_to_request_auth(request.get("auth")),
            tags: vec!["postman-import".to_string()],
        });
    }
    Ok(requests)
}

fn example_from_schema(schema: &Value) -> Value {
    if !schema.is_object() {
        return Value::Null;
    }
    if let Some(example) = schema.get("example") {
        return example.clone();
    }
    if let Some(default_value) = schema.get("default") {
        return default_value.clone();
    }
    let kind = schema.get("type").and_then(Value::as_str).unwrap_or_default();
    if kind == "object" || schema.get("properties").and_then(Value::as_object).is_some() {
        let mut map = Map::new();
        if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
            for (key, value) in properties {
                map.insert(key.clone(), example_from_schema(value));
            }
        }
        return Value::Object(map);
    }
    if kind == "array" {
        return Value::Array(vec![example_from_schema(
            schema.get("items").unwrap_or(&Value::Null),
        )]);
    }
    match kind {
        "integer" | "number" => json!(0),
        "boolean" => json!(true),
        "string" => json!(""),
        _ => Value::Null,
    }
}

fn example_from_media(media: Option<&Value>) -> Value {
    let Some(media) = media else {
        return Value::Null;
    };
    if let Some(example) = media.get("example") {
        return example.clone();
    }
    if let Some(examples) = media.get("examples").and_then(Value::as_object)
        && let Some((_, first)) = examples.iter().next()
    {
        if let Some(value) = first.get("value") {
            return value.clone();
        }
        return first.clone();
    }
    example_from_schema(media.get("schema").unwrap_or(&Value::Null))
}

fn form_example_from_schema(schema: Option<&Value>) -> String {
    let example = example_from_schema(schema.unwrap_or(&Value::Null));
    let Some(map) = example.as_object() else {
        return String::new();
    };
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (key, value) in map {
        let text = match value {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        serializer.append_pair(key, &text);
    }
    serializer.finish()
}

fn body_from_openapi_content(content: Option<&Value>) -> HttpBody {
    let Some(content) = content.and_then(Value::as_object) else {
        return HttpBody::default();
    };
    if let Some((_, media)) = content
        .iter()
        .find(|(kind, _)| kind.contains("application/json"))
    {
        return HttpBody {
            kind: "json".to_string(),
            content: stringify_value(&example_from_media(Some(media))),
        };
    }
    if let Some((_, media)) = content
        .iter()
        .find(|(kind, _)| kind.contains("application/x-www-form-urlencoded"))
    {
        let example = example_from_media(Some(media));
        let content_text = if let Some(map) = example.as_object() {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            for (key, value) in map {
                let text = match value {
                    Value::Null => String::new(),
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                serializer.append_pair(key, &text);
            }
            serializer.finish()
        } else {
            form_example_from_schema(media.get("schema"))
        };
        return HttpBody {
            kind: "form".to_string(),
            content: content_text,
        };
    }
    if let Some((_, media)) = content.iter().find(|(kind, _)| kind.starts_with("text/")) {
        return HttpBody {
            kind: "text".to_string(),
            content: stringify_value(&example_from_media(Some(media))),
        };
    }
    if let Some((_, media)) = content.iter().next() {
        return HttpBody {
            kind: "text".to_string(),
            content: stringify_value(&example_from_media(Some(media))),
        };
    }
    HttpBody::default()
}

fn build_url_from_openapi_path(path: &str, servers: Option<&Value>) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    let server_url = servers
        .and_then(Value::as_array)
        .and_then(|items| items.iter().find(|item| !s(item, "url").is_empty()))
        .map(|item| s(item, "url"));
    match server_url {
        Some(server) => format!(
            "{}/{}",
            server.trim_end_matches('/'),
            path.trim_start_matches('/')
        ),
        None => path.to_string(),
    }
}

fn value_from_parameter(parameter: &Value) -> String {
    if let Some(example) = parameter.get("example") {
        return stringify_value(example);
    }
    if let Some(value) = parameter.get("value") {
        return stringify_value(value);
    }
    if let Some(schema) = parameter.get("schema") {
        return stringify_value(&example_from_schema(schema));
    }
    String::new()
}

fn openapi_parameters_to_parts(parameters: &[Value]) -> (Vec<HttpKeyValue>, Vec<HttpKeyValue>) {
    let mut headers = Vec::new();
    let mut params = Vec::new();
    for parameter in parameters {
        let name = s(parameter, "name");
        if name.is_empty() {
            continue;
        }
        let location = s(parameter, "in");
        let description = [location.as_str(), s(parameter, "description").as_str()]
            .iter()
            .filter(|part| !part.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ");
        let item = new_kv_with_description(&name, &value_from_parameter(parameter), &description);
        match location.as_str() {
            "header" => headers.push(item),
            "cookie" => {}
            _ => params.push(item),
        }
    }
    (headers, params)
}

fn append_unique_tag(mut tags: Vec<String>, required: &str) -> Vec<String> {
    if !tags.iter().any(|tag| tag == required) {
        tags.push(required.to_string());
    }
    tags.retain(|tag| !tag.is_empty());
    tags
}

/// 解析 OpenAPI 3 / Swagger 文档（按 path + method 展开）。
pub(crate) fn parse_openapi(input: &str) -> Result<Vec<NewHttpRequest>, String> {
    let parsed = crate::util::parse_json(input, "OpenAPI 导入")?;
    parse_openapi_value(&parsed)
}

fn parse_openapi_value(parsed: &Value) -> Result<Vec<NewHttpRequest>, String> {
    let Some(paths) = parsed.get("paths").and_then(Value::as_object) else {
        return Err("OpenAPI 文档缺少 paths".to_string());
    };
    let servers = parsed.get("servers");
    let mut requests = Vec::new();
    for (path, path_item) in paths {
        if !path_item.is_object() {
            continue;
        }
        let shared_parameters = arr(path_item, "parameters");
        for method in HTTP_METHODS {
            let Some(operation) = path_item.get(method.to_lowercase().as_str()) else {
                continue;
            };
            if !operation.is_object() {
                continue;
            }
            let mut parameters: Vec<Value> = shared_parameters.to_vec();
            parameters.extend(arr(operation, "parameters").iter().cloned());
            let (headers, params) = openapi_parameters_to_parts(&parameters);
            let body = body_from_openapi_content(
                operation
                    .get("requestBody")
                    .and_then(|body| body.get("content")),
            );
            let name = {
                let summary = trimmed(operation, "summary");
                let operation_id = trimmed(operation, "operationId");
                if !summary.is_empty() {
                    summary
                } else if !operation_id.is_empty() {
                    operation_id
                } else {
                    format!("{method} {path}")
                }
            };
            let description = {
                let text = trimmed(operation, "description");
                if text.is_empty() {
                    let summary = trimmed(operation, "summary");
                    if summary.is_empty() {
                        "从 OpenAPI 导入".to_string()
                    } else {
                        summary
                    }
                } else {
                    text
                }
            };
            let tags = append_unique_tag(
                arr(operation, "tags")
                    .iter()
                    .map(|tag| tag.as_str().unwrap_or_default().to_string())
                    .filter(|tag| !tag.is_empty())
                    .collect(),
                "openapi-import",
            );
            requests.push(NewHttpRequest {
                name,
                method: method.to_string(),
                url: build_url_from_openapi_path(path, servers),
                description,
                headers,
                params,
                body,
                auth: HttpAuth::default(),
                tags,
            });
        }
    }
    if requests.is_empty() {
        return Err("OpenAPI 文档中没有可导入的接口".to_string());
    }
    Ok(requests)
}

fn has_postman_schema(value: &Value) -> bool {
    value
        .get("info")
        .and_then(|info| info.get("schema"))
        .and_then(Value::as_str)
        .is_some_and(|schema| schema.contains("postman"))
        || value.get("item").is_some()
}

fn apifox_parameters_to_key_values(parameters: &[Value]) -> Vec<HttpKeyValue> {
    parameters
        .iter()
        .filter(|parameter| {
            parameter.get("enable").and_then(Value::as_bool) != Some(false)
                && parameter.get("enabled").and_then(Value::as_bool) != Some(false)
        })
        .map(|parameter| {
            let mut name = s(parameter, "name");
            if name.is_empty() {
                name = s(parameter, "key");
            }
            new_kv_with_description(
                &name,
                &value_from_parameter(parameter),
                &s(parameter, "description"),
            )
        })
        .filter(|item| !item.key.is_empty())
        .collect()
}

fn body_from_apifox_request_body(body: Option<&Value>) -> HttpBody {
    let Some(body) = body else {
        return HttpBody::default();
    };
    if let Some(content) = body.get("content") {
        return body_from_openapi_content(Some(content));
    }
    let kind = body.get("type").and_then(Value::as_str).unwrap_or_default();
    let first_example = body
        .get("examples")
        .and_then(Value::as_array)
        .and_then(|items| items.first());
    let example = match first_example {
        Some(item) if item.get("value").is_some() => item.get("value").cloned().unwrap(),
        Some(item) => item.clone(),
        None => Value::Null,
    };
    let raw = body.get("raw").map(stringify_value).unwrap_or_default();
    if kind.contains("application/json") || kind.contains("json") {
        return HttpBody {
            kind: "json".to_string(),
            content: if example.is_null() {
                raw
            } else {
                stringify_value(&example)
            },
        };
    }
    if kind.contains("application/x-www-form-urlencoded") || kind.contains("form") {
        return HttpBody {
            kind: "form".to_string(),
            content: if example.is_null() {
                raw
            } else {
                stringify_value(&example)
            },
        };
    }
    if !example.is_null() || !raw.is_empty() {
        return HttpBody {
            kind: "text".to_string(),
            content: if !example.is_null() {
                stringify_value(&example)
            } else {
                raw
            },
        };
    }
    HttpBody::default()
}

/// 解析 Apifox 导出：兼容 OpenAPI 兼容结构、Postman 兼容结构与 Apifox 自有树结构。
pub(crate) fn parse_apifox(input: &str) -> Result<Vec<NewHttpRequest>, String> {
    let parsed = crate::util::parse_json(input, "Apifox 导入")?;
    if parsed.get("openapi").is_some() || parsed.get("swagger").is_some() {
        let mut requests = parse_openapi_value(&parsed)?;
        for request in &mut requests {
            request.tags = append_unique_tag(std::mem::take(&mut request.tags), "apifox-import");
        }
        return Ok(requests);
    }
    if has_postman_schema(&parsed) {
        let mut requests = parse_postman(input)?;
        for request in &mut requests {
            request.tags = append_unique_tag(std::mem::take(&mut request.tags), "apifox-import");
        }
        return Ok(requests);
    }
    let roots: Vec<Value> = if let Some(items) = parsed.get("apiCollection").and_then(Value::as_array) {
        items.clone()
    } else {
        parsed
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let mut requests = Vec::new();
    visit_apifox_items(&roots, &mut requests);
    if requests.is_empty() {
        return Err("Apifox 文档中没有可导入的接口".to_string());
    }
    Ok(requests)
}

fn visit_apifox_items(items: &[Value], requests: &mut Vec<NewHttpRequest>) {
    for item in items {
        let api = item
            .get("api")
            .filter(|value| value.is_object())
            .or_else(|| item.get("request").filter(|value| value.is_object()));
        if let Some(api) = api {
            let method = normalize_method(&s(api, "method"));
            let parameters = api.get("parameters").cloned().unwrap_or(Value::Null);
            let headers = apifox_parameters_to_key_values(arr(&parameters, "header"));
            let mut params = apifox_parameters_to_key_values(arr(&parameters, "query"));
            params.extend(apifox_parameters_to_key_values(arr(&parameters, "path")));
            let url = {
                let url = s(api, "url");
                if url.is_empty() {
                    s(api, "path")
                } else {
                    url
                }
            };
            let name = s(item, "name");
            let description = {
                let text = s(api, "description");
                if text.is_empty() {
                    "从 Apifox 导入".to_string()
                } else {
                    text
                }
            };
            let tags = append_unique_tag(
                arr(api, "tags")
                    .iter()
                    .map(|tag| tag.as_str().unwrap_or_default().to_string())
                    .filter(|tag| !tag.is_empty())
                    .collect(),
                "apifox-import",
            );
            requests.push(NewHttpRequest {
                name: if name.is_empty() {
                    format!("{method} {url}")
                } else {
                    name
                },
                method,
                url,
                description,
                headers,
                params,
                body: body_from_apifox_request_body(api.get("requestBody")),
                auth: HttpAuth::default(),
                tags,
            });
        }
        visit_apifox_items(arr(item, "items"), requests);
        visit_apifox_items(arr(item, "children"), requests);
    }
}

fn parse_request_url_for_export(url: &str) -> (Option<String>, String, Vec<HttpKeyValue>) {
    match Url::parse(url) {
        Ok(parsed) => {
            let server_url = format!(
                "{}://{}",
                parsed.scheme(),
                parsed
                    .host_str()
                    .map(|host| match parsed.port() {
                        Some(port) => format!("{host}:{port}"),
                        None => host.to_string(),
                    })
                    .unwrap_or_default()
            );
            let path = if parsed.path().is_empty() {
                "/".to_string()
            } else {
                parsed.path().to_string()
            };
            let query_params = parsed
                .query_pairs()
                .map(|(key, value)| new_kv(&key, &value))
                .collect();
            (Some(server_url), path, query_params)
        }
        Err(_) => {
            let (path, query) = match url.split_once('?') {
                Some((path, query)) => (path, query),
                None => (url, ""),
            };
            let query_params = url::form_urlencoded::parse(query.as_bytes())
                .map(|(key, value)| new_kv(&key, &value))
                .collect();
            (
                None,
                if path.is_empty() {
                    "/".to_string()
                } else {
                    path.to_string()
                },
                query_params,
            )
        }
    }
}

fn request_body_to_openapi_content(body: &HttpBody) -> Option<Value> {
    if body.kind == "none" || body.content.is_empty() {
        return None;
    }
    if body.kind == "json" {
        return Some(json!({
            "application/json": {
                "schema": {"type": "object"},
                "example": parse_json_or_text(&body.content)
            }
        }));
    }
    if body.kind == "form" {
        let mut map = Map::new();
        for (key, value) in url::form_urlencoded::parse(body.content.as_bytes()) {
            map.insert(key.into_owned(), Value::String(value.into_owned()));
        }
        return Some(json!({
            "application/x-www-form-urlencoded": {
                "schema": {"type": "object"},
                "example": Value::Object(map)
            }
        }));
    }
    Some(json!({
        "text/plain": {
            "schema": {"type": "string"},
            "example": body.content
        }
    }))
}

/// 导出集合为 OpenAPI 3.0.3 文档（敏感 header 值脱敏）。
pub(crate) fn export_collection_as_openapi(
    collection: &HttpCollection,
    requests: &[HttpRequestRecord],
) -> Result<String, String> {
    let mut servers: Vec<String> = Vec::new();
    let mut paths = Map::new();
    let mut security_schemes = Map::new();

    for request in requests {
        let (server_url, path, query_params) = parse_request_url_for_export(&request.url);
        if let Some(server) = server_url
            && !servers.contains(&server)
        {
            servers.push(server);
        }
        let enabled_headers: Vec<HttpKeyValue> = enabled_key_values(&request.headers)
            .into_iter()
            .filter(|header| !header.key.eq_ignore_ascii_case("content-type"))
            .collect();
        let header_keys: Vec<String> = enabled_headers
            .iter()
            .map(|header| header.key.clone())
            .collect();

        let mut parameters = Vec::new();
        for param in enabled_key_values(&request.params) {
            parameters.push(json!({
                "name": param.key,
                "in": "query",
                "required": false,
                "description": param.description,
                "schema": {"type": "string"},
                "example": param.value
            }));
        }
        for param in query_params {
            parameters.push(json!({
                "name": param.key,
                "in": "query",
                "required": false,
                "description": param.description,
                "schema": {"type": "string"},
                "example": param.value
            }));
        }
        for header in &enabled_headers {
            parameters.push(json!({
                "name": header.key,
                "in": if header_keys.contains(&header.key) { "header" } else { "query" },
                "required": false,
                "description": header.description,
                "schema": {"type": "string"},
                "example": redacted_header_value(header)
            }));
        }

        let operation_id = format!(
            "{}_{}",
            request.method.to_lowercase(),
            request
                .id
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() || ch == '_' { ch } else { '_' })
                .collect::<String>()
        );
        let mut operation = Map::new();
        operation.insert("summary".into(), json!(request.name));
        operation.insert("description".into(), json!(request.description));
        operation.insert("operationId".into(), json!(operation_id));
        operation.insert("tags".into(), json!([collection.name]));
        operation.insert("parameters".into(), Value::Array(parameters));
        operation.insert(
            "responses".into(),
            json!({"200": {"description": "成功响应"}}),
        );
        if !matches!(request.method.as_str(), "GET" | "HEAD")
            && let Some(content) = request_body_to_openapi_content(&request.body)
        {
            operation.insert("requestBody".into(), json!({"content": content}));
        }
        if request.auth.kind == "bearer" {
            security_schemes.insert("bearerAuth".into(), json!({"type": "http", "scheme": "bearer"}));
            operation.insert("security".into(), json!([{"bearerAuth": []}]));
        } else if request.auth.kind == "basic" {
            security_schemes.insert("basicAuth".into(), json!({"type": "http", "scheme": "basic"}));
            operation.insert("security".into(), json!([{"basicAuth": []}]));
        }

        let path_entry = paths
            .entry(path)
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(map) = path_entry {
            map.insert(
                request.method.to_lowercase(),
                Value::Object(operation),
            );
        }
    }

    if servers.is_empty() {
        servers.push("http://localhost".to_string());
    }
    let document = json!({
        "openapi": OPENAPI_VERSION,
        "info": {
            "title": collection.name,
            "description": if collection.description.is_empty() { "doggy-toolbox 导出的 API 集合" } else { collection.description.as_str() },
            "version": "1.0.0"
        },
        "servers": servers.iter().map(|url| json!({"url": url})).collect::<Vec<_>>(),
        "paths": Value::Object(paths),
        "components": {"securitySchemes": Value::Object(security_schemes)}
    });
    serde_json::to_string_pretty(&document)
        .map_err(|error| format!("序列化 OpenAPI 文档失败：{error}"))
}

/// 导出集合为 Postman Collection v2.1 文档。
pub(crate) fn export_collection_as_postman(
    collection: &HttpCollection,
    requests: &[HttpRequestRecord],
) -> Result<String, String> {
    let items: Vec<Value> = requests
        .iter()
        .map(|request| {
            let headers: Vec<Value> = enabled_key_values(&request.headers)
                .iter()
                .map(|header| {
                    json!({
                        "key": header.key,
                        "value": header.value,
                        "disabled": false,
                        "description": header.description
                    })
                })
                .collect();
            let body_content = body_content_for_export(request);
            let mut request_value = Map::new();
            request_value.insert("method".into(), json!(request.method));
            request_value.insert("header".into(), Value::Array(headers));
            request_value.insert("url".into(), json!(request.url));
            if !body_content.is_empty() && !matches!(request.method.as_str(), "GET" | "HEAD") {
                request_value.insert(
                    "body".into(),
                    json!({
                        "mode": if request.body.kind == "form" { "urlencoded" } else { "raw" },
                        "raw": body_content
                    }),
                );
            }
            if request.auth.kind == "bearer" {
                request_value.insert(
                    "auth".into(),
                    json!({"type": "bearer", "bearer": [{"key": "token", "value": request.auth.token}]}),
                );
            } else if request.auth.kind == "basic" {
                request_value.insert(
                    "auth".into(),
                    json!({
                        "type": "basic",
                        "basic": [
                            {"key": "username", "value": request.auth.username},
                            {"key": "password", "value": request.auth.password}
                        ]
                    }),
                );
            }
            request_value.insert("description".into(), json!(request.description));
            json!({"name": request.name, "request": Value::Object(request_value)})
        })
        .collect();
    let document = json!({
        "info": {"name": collection.name, "schema": POSTMAN_SCHEMA_URL},
        "item": items
    });
    serde_json::to_string_pretty(&document)
        .map_err(|error| format!("序列化 Postman 文档失败：{error}"))
}

fn request_to_apifox_item(request: &HttpRequestRecord) -> Value {
    let query: Vec<Value> = enabled_key_values(&request.params)
        .iter()
        .map(|param| {
            json!({"name": param.key, "value": param.value, "description": param.description, "enable": true})
        })
        .collect();
    let header: Vec<Value> = enabled_key_values(&request.headers)
        .iter()
        .map(|header| {
            json!({"name": header.key, "value": redacted_header_value(header), "description": header.description, "enable": true})
        })
        .collect();
    let body_content = body_content_for_export(request);
    let request_body = if !body_content.is_empty()
        && !matches!(request.method.as_str(), "GET" | "HEAD")
    {
        let kind = match request.body.kind.as_str() {
            "json" => "application/json",
            "form" => "application/x-www-form-urlencoded",
            _ => "text/plain",
        };
        json!({"type": kind, "examples": [{"name": "默认示例", "value": body_content}]})
    } else {
        Value::Null
    };
    let mut api = Map::new();
    api.insert("method".into(), json!(request.method));
    api.insert("path".into(), json!(request.url));
    api.insert("description".into(), json!(request.description));
    api.insert("tags".into(), json!(request.tags));
    api.insert(
        "parameters".into(),
        json!({"query": query, "header": header}),
    );
    if !request_body.is_null() {
        api.insert("requestBody".into(), request_body);
    }
    json!({"name": request.name, "api": Value::Object(api)})
}

/// 导出集合为 Apifox 文档。
pub(crate) fn export_collection_as_apifox(
    collection: &HttpCollection,
    requests: &[HttpRequestRecord],
) -> Result<String, String> {
    let items: Vec<Value> = requests.iter().map(request_to_apifox_item).collect();
    let document = json!({
        "info": {
            "name": collection.name,
            "description": if collection.description.is_empty() { "doggy-toolbox 导出的 Apifox 集合" } else { collection.description.as_str() }
        },
        "apiCollection": [{"name": collection.name, "items": items}]
    });
    serde_json::to_string_pretty(&document)
        .map_err(|error| format!("序列化 Apifox 文档失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_record() -> HttpRequestRecord {
        HttpRequestRecord {
            id: "req-1".into(),
            collection_id: "default".into(),
            name: "登录".into(),
            method: "POST".into(),
            url: "https://api.example.com/login".into(),
            description: "示例".into(),
            headers: vec![
                HttpKeyValue {
                    id: "1".into(),
                    key: "Content-Type".into(),
                    value: "application/json".into(),
                    enabled: true,
                    description: String::new(),
                },
                HttpKeyValue {
                    id: "2".into(),
                    key: "Authorization".into(),
                    value: "Bearer secret-token".into(),
                    enabled: true,
                    description: String::new(),
                },
                HttpKeyValue {
                    id: "3".into(),
                    key: "X-Off".into(),
                    value: "off".into(),
                    enabled: false,
                    description: String::new(),
                },
            ],
            params: vec![HttpKeyValue {
                id: "p1".into(),
                key: "lang".into(),
                value: "zh".into(),
                enabled: true,
                description: String::new(),
            }],
            body: HttpBody {
                kind: "json".into(),
                content: "{\"user\":\"a\"}".into(),
            },
            auth: HttpAuth {
                kind: "bearer".into(),
                token: "token-123".into(),
                username: String::new(),
                password: String::new(),
            },
            tags: vec!["登录".into()],
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn sample_collection() -> HttpCollection {
        HttpCollection {
            id: "default".into(),
            name: "示例集合".into(),
            description: String::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn parse_curl_handles_common_flags() {
        let request = parse_curl(
            "curl -X POST 'https://api.example.com/users' \\\n  -H 'Content-Type: application/json' \\\n  -H \"X-Token: abc\" \\\n  -u user:pass \\\n  -d '{\"name\":\"狗狗\"}'",
        )
        .unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.url, "https://api.example.com/users");
        assert_eq!(request.headers.len(), 2);
        assert_eq!(request.headers[0].key, "Content-Type");
        assert_eq!(request.headers[1].value, "abc");
        assert_eq!(request.body.kind, "json");
        assert_eq!(request.body.content, "{\"name\":\"狗狗\"}");
        assert_eq!(request.auth.kind, "basic");
        assert_eq!(request.auth.username, "user");
        assert_eq!(request.auth.password, "pass");
        assert_eq!(request.tags, vec!["curl-import"]);
        assert!(request.name.starts_with("POST https://"));

        let data_only = parse_curl("curl https://example.com -d 'a=1'").unwrap();
        assert_eq!(data_only.method, "POST");
        assert_eq!(data_only.body.kind, "text");
        assert!(parse_curl("wget https://example.com").is_err());
        assert!(parse_curl("curl -X GET").is_err());
    }

    #[test]
    fn export_curl_contains_headers_and_body() {
        let record = sample_record();
        let curl = export_request_as_curl(&record);
        assert!(curl.starts_with("curl -X POST 'https://api.example.com/login'"));
        assert!(curl.contains("-H 'Content-Type: application/json'"));
        assert!(curl.contains("-H 'Authorization: Bearer token-123'"));
        assert!(!curl.contains("X-Off"));
        assert!(curl.contains("--data-raw '{\"user\":\"a\"}'"));
        let httpie = export_request_as_httpie(&record);
        assert!(httpie.starts_with("http POST 'https://api.example.com/login'"));
    }

    #[test]
    fn export_code_snippets_cover_all_languages() {
        let record = sample_record();
        for language in ["fetch", "axios", "python", "node", "php", "go"] {
            let code = export_request_as_code_snippet(&record, language).unwrap();
            assert!(code.contains("https://api.example.com/login?lang=zh"), "{language}");
            assert!(code.contains("Bearer token-123"), "{language}");
        }
        assert!(export_request_as_code_snippet(&record, "ruby").is_err());
    }

    #[test]
    fn postman_round_trip_keeps_requests() {
        let record = sample_record();
        let exported = export_collection_as_postman(&sample_collection(), &[record.clone()]).unwrap();
        let value: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(value["info"]["schema"], POSTMAN_SCHEMA_URL);
        let parsed = parse_postman(&exported).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "登录");
        assert_eq!(parsed[0].method, "POST");
        assert_eq!(parsed[0].url, "https://api.example.com/login");
        let parsed_value: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(parsed_value["item"][0]["request"]["auth"]["type"], "bearer");
        assert_eq!(parsed[0].body.kind, "json");
    }

    #[test]
    fn openapi_import_and_export_round_trip_with_redaction() {
        let document = json!({
            "openapi": "3.0.3",
            "info": {"title": "Demo", "version": "1"},
            "servers": [{"url": "https://api.example.com"}],
            "paths": {
                "/users/{id}": {
                    "parameters": [{"name": "id", "in": "path", "example": 42}],
                    "get": {
                        "summary": "获取用户",
                        "tags": ["用户"],
                        "parameters": [{"name": "X-Trace", "in": "header", "example": "t1"}],
                        "responses": {"200": {"description": "ok"}}
                    },
                    "post": {
                        "operationId": "createUser",
                        "requestBody": {
                            "content": {
                                "application/json": {
                                    "schema": {
                                        "type": "object",
                                        "properties": {"name": {"type": "string", "example": "狗狗"}}
                                    }
                                }
                            }
                        },
                        "responses": {"200": {"description": "ok"}}
                    }
                }
            }
        });
        let parsed = parse_openapi(&document.to_string()).unwrap();
        assert_eq!(parsed.len(), 2);
        let get = parsed.iter().find(|item| item.method == "GET").unwrap();
        assert_eq!(get.url, "https://api.example.com/users/{id}");
        assert_eq!(get.name, "获取用户");
        assert_eq!(get.headers[0].key, "X-Trace");
        assert_eq!(get.params[0].key, "id");
        assert_eq!(get.params[0].value, "42");
        let post = parsed.iter().find(|item| item.method == "POST").unwrap();
        assert_eq!(post.body.kind, "json");
        assert!(post.body.content.contains("狗狗"));

        let mut record = sample_record();
        record.url = "https://api.example.com/users/1?q=1".into();
        let exported =
            export_collection_as_openapi(&sample_collection(), &[record]).unwrap();
        assert!(!exported.contains("secret-token"));
        assert!(exported.contains("***REDACTED***"));
        let value: Value = serde_json::from_str(&exported).unwrap();
        assert_eq!(value["openapi"], OPENAPI_VERSION);
        assert_eq!(value["servers"][0]["url"], "https://api.example.com");
        assert_eq!(value["paths"]["/users/1"]["post"]["summary"], "登录");
        assert!(parse_openapi("{\"info\":{}}").is_err());
    }

    #[test]
    fn apifox_import_handles_tree_and_redacts_on_export() {
        let document = json!({
            "info": {"name": "Apifox 示例"},
            "apiCollection": [{
                "name": "目录",
                "items": [{
                    "name": "查询",
                    "api": {
                        "method": "GET",
                        "path": "https://api.example.com/search",
                        "description": "搜索",
                        "tags": ["搜索"],
                        "parameters": {
                            "query": [{"name": "q", "value": "dog", "enable": true}],
                            "header": [{"name": "X-Key", "value": "abc", "enable": true}]
                        }
                    }
                }]
            }]
        });
        let parsed = parse_apifox(&document.to_string()).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].method, "GET");
        assert_eq!(parsed[0].params[0].key, "q");
        assert_eq!(parsed[0].headers[0].key, "X-Key");
        assert!(parsed[0].tags.contains(&"apifox-import".to_string()));

        let exported =
            export_collection_as_apifox(&sample_collection(), &[sample_record()]).unwrap();
        assert!(exported.contains("***REDACTED***"));
        assert!(!exported.contains("secret-token"));
        // Apifox 兼容 OpenAPI 文档也能走同一入口。
        let via_openapi = parse_apifox(
            &json!({"openapi": "3.0.0", "paths": {"/ping": {"get": {"summary": "ping"}}}}).to_string(),
        )
        .unwrap();
        assert_eq!(via_openapi.len(), 1);
        assert_eq!(via_openapi[0].url, "/ping");
        assert!(parse_apifox("{\"info\":{}}").is_err());
    }

    #[test]
    fn body_type_detection_matches_web() {
        let headers = vec![new_kv("Content-Type", "application/json; charset=utf-8")];
        assert_eq!(detect_body_type(&headers, "{\"a\":1}"), "json");
        let form_headers = vec![new_kv("Content-Type", "application/x-www-form-urlencoded")];
        assert_eq!(detect_body_type(&form_headers, "a=1"), "form");
        assert_eq!(detect_body_type(&[], "[1,2]"), "json");
        assert_eq!(detect_body_type(&[], "plain"), "text");
        assert_eq!(detect_body_type(&[], ""), "none");
    }
}
