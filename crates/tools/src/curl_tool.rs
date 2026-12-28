//! cURL 解析与代码生成（Python 版 `tools_m13_utils.js` 的移植，Rust 前端没有该工具）。
//!
//! 支持把 `curl ...` 命令解析成 URL / 方法 / 头 / Cookie / 认证 / 请求体，
//! 再生成 fetch、axios、Python requests、Node http、PHP cURL、Go 六种代码片段。

use cpui::Ui;
use regex::Regex;

use crate::ui_kit::{self, Snapshot, TextState};

#[derive(Default)]
pub struct State {
    pub curl: TextState,
}

impl State {
    pub fn snapshot(&self) -> Snapshot {
        self.curl.snapshot()
    }
}

/// cURL 解析结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParsedCurl {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub data: Option<String>,
    pub cookies: Vec<(String, String)>,
    pub auth: Option<String>,
    pub insecure: bool,
    pub compressed: bool,
    pub errors: Vec<String>,
}

fn set_pair(list: &mut Vec<(String, String)>, key: String, value: String) {
    if let Some(existing) = list.iter_mut().find(|(name, _)| *name == key) {
        existing.1 = value;
    } else {
        list.push((key, value));
    }
}

/// 分词：处理 `$'...'`、单引号、双引号与反斜杠转义。
pub fn tokenize_curl(input: &str) -> Vec<String> {
    let chars: Vec<char> = input.chars().collect();
    let len = chars.len();
    let mut tokens = Vec::new();
    let mut index = 0;

    while index < len {
        while index < len && chars[index].is_whitespace() {
            index += 1;
        }
        if index >= len {
            break;
        }
        let mut token = String::new();

        if chars[index] == '$' && index + 1 < len && chars[index + 1] == '\'' {
            // bash ANSI-C 引用
            index += 2;
            while index < len && chars[index] != '\'' {
                if chars[index] == '\\' && index + 1 < len {
                    match chars[index + 1] {
                        'n' => {
                            token.push('\n');
                            index += 2;
                        }
                        'r' => {
                            token.push('\r');
                            index += 2;
                        }
                        't' => {
                            token.push('\t');
                            index += 2;
                        }
                        '\\' => {
                            token.push('\\');
                            index += 2;
                        }
                        '\'' => {
                            token.push('\'');
                            index += 2;
                        }
                        _ => {
                            token.push(chars[index]);
                            index += 1;
                        }
                    }
                } else {
                    token.push(chars[index]);
                    index += 1;
                }
            }
            index += 1;
        } else if chars[index] == '\'' {
            index += 1;
            while index < len && chars[index] != '\'' {
                token.push(chars[index]);
                index += 1;
            }
            index += 1;
        } else if chars[index] == '"' {
            index += 1;
            while index < len && chars[index] != '"' {
                if chars[index] == '\\' && index + 1 < len {
                    let next = chars[index + 1];
                    if matches!(next, '"' | '\\' | '$' | '`') {
                        token.push(next);
                        index += 2;
                    } else if next == 'n' {
                        token.push('\n');
                        index += 2;
                    } else {
                        token.push(chars[index]);
                        index += 1;
                    }
                } else {
                    token.push(chars[index]);
                    index += 1;
                }
            }
            index += 1;
        } else {
            while index < len && !chars[index].is_whitespace() {
                if chars[index] == '\\' && index + 1 < len {
                    token.push(chars[index + 1]);
                    index += 2;
                } else {
                    token.push(chars[index]);
                    index += 1;
                }
            }
        }

        if !token.is_empty() {
            tokens.push(token);
        }
    }
    tokens
}

fn parse_cookie_string(cookie_str: &str, target: &mut Vec<(String, String)>) {
    for pair in cookie_str.split(';') {
        if let Some(equal_index) = pair.find('=') {
            if equal_index > 0 {
                let key = pair[..equal_index].trim().to_string();
                let value = pair[equal_index + 1..].trim().to_string();
                set_pair(target, key, value);
            }
        }
    }
}

/// 解析 cURL 命令。
pub fn parse_curl(curl_command: &str) -> ParsedCurl {
    let mut result = ParsedCurl {
        method: "GET".to_string(),
        ..Default::default()
    };
    if curl_command.trim().is_empty() {
        result.errors.push("无效的 cURL 命令".to_string());
        return result;
    }
    // 规范化：移除换行续行符、合并多行
    let continuation = Regex::new(r"\\\r?\n").expect("固定正则");
    let newlines = Regex::new(r"\r?\n").expect("固定正则");
    let normalized = continuation.replace_all(curl_command, " ");
    let cmd = newlines.replace_all(&normalized, " ").trim().to_string();

    let prefix = Regex::new(r"(?i)^curl\s").expect("固定正则");
    if !prefix.is_match(&cmd) {
        result.errors.push("命令必须以 curl 开头".to_string());
        return result;
    }
    let strip_prefix = Regex::new(r"(?i)^curl\s+").expect("固定正则");
    let rest = strip_prefix.replace(&cmd, "").to_string();

    let tokens = tokenize_curl(&rest);
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index].as_str();
        match token {
            "-X" | "--request" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    result.method = tokens[index].to_uppercase();
                }
            }
            "-H" | "--header" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    let header = &tokens[index];
                    if let Some(colon) = header.find(':') {
                        if colon > 0 {
                            let key = header[..colon].trim().to_string();
                            let value = header[colon + 1..].trim().to_string();
                            set_pair(&mut result.headers, key, value);
                        }
                    }
                }
            }
            "-d" | "--data" | "--data-raw" | "--data-binary" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    result.data = Some(tokens[index].clone());
                    if result.method == "GET" {
                        result.method = "POST".to_string();
                    }
                }
            }
            "--data-urlencode" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    let encoded = crate::util::percent_encode_component(&tokens[index]);
                    result.data = Some(match result.data.take() {
                        Some(existing) => format!("{existing}&{encoded}"),
                        None => encoded,
                    });
                    if result.method == "GET" {
                        result.method = "POST".to_string();
                    }
                }
            }
            "-b" | "--cookie" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    parse_cookie_string(&tokens[index], &mut result.cookies);
                }
            }
            "-u" | "--user" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    result.auth = Some(tokens[index].clone());
                }
            }
            "-k" | "--insecure" => result.insecure = true,
            "--compressed" => result.compressed = true,
            "-A" | "--user-agent" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    set_pair(&mut result.headers, "User-Agent".to_string(), tokens[index].clone());
                }
            }
            "-e" | "--referer" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    set_pair(&mut result.headers, "Referer".to_string(), tokens[index].clone());
                }
            }
            "--json" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    result.data = Some(tokens[index].clone());
                    set_pair(
                        &mut result.headers,
                        "Content-Type".to_string(),
                        "application/json".to_string(),
                    );
                    set_pair(
                        &mut result.headers,
                        "Accept".to_string(),
                        "application/json".to_string(),
                    );
                    if result.method == "GET" {
                        result.method = "POST".to_string();
                    }
                }
            }
            "-F" | "--form" => {
                if index + 1 < tokens.len() {
                    index += 1;
                    if result.method == "GET" {
                        result.method = "POST".to_string();
                    }
                }
            }
            "-o" | "--output" | "-O" | "--remote-name" | "-L" | "--location" | "-s" | "--silent"
            | "-S" | "--show-error" | "-v" | "--verbose" | "-I" | "--head" | "-G" | "--get"
            | "--connect-timeout" | "--max-time" => {
                if matches!(token, "--connect-timeout" | "--max-time" | "-o" | "--output") {
                    index += 1;
                }
                if matches!(token, "-I" | "--head") {
                    result.method = "HEAD".to_string();
                }
                if matches!(token, "-G" | "--get") {
                    result.method = "GET".to_string();
                }
            }
            _ => {
                if !token.starts_with('-') && result.url.is_empty() {
                    result.url = token.to_string();
                }
            }
        }
        index += 1;
    }

    if result.url.is_empty() {
        result.errors.push("未找到 URL".to_string());
    }
    result
}

fn escape_js(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('\'', "\\'")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn escape_go(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn try_parse_json(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok()
}

fn headers_with_cookie(parsed: &ParsedCurl) -> Vec<(String, String)> {
    let mut headers = parsed.headers.clone();
    if !parsed.cookies.is_empty() {
        let cookie = parsed
            .cookies
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        set_pair(&mut headers, "Cookie".to_string(), cookie);
    }
    headers
}

/// 生成 JavaScript Fetch 代码。
pub fn to_fetch(parsed: &ParsedCurl) -> String {
    let headers = headers_with_cookie(parsed);
    let has_options = parsed.method != "GET" || !headers.is_empty() || parsed.data.is_some();
    let mut lines = Vec::new();
    lines.push(format!(
        "fetch('{}'{}",
        escape_js(&parsed.url),
        if has_options { ", {" } else { ")" }
    ));
    if has_options {
        if parsed.method != "GET" {
            lines.push(format!("  method: '{}',", parsed.method));
        }
        if !headers.is_empty() {
            lines.push("  headers: {".to_string());
            for (key, value) in &headers {
                lines.push(format!("    '{}': '{}',", escape_js(key), escape_js(value)));
            }
            lines.push("  },".to_string());
        }
        if let Some(data) = &parsed.data {
            if try_parse_json(data) {
                lines.push(format!("  body: JSON.stringify({data}),"));
            } else {
                lines.push(format!("  body: '{}',", escape_js(data)));
            }
        }
        lines.push("})".to_string());
    }
    lines.push(".then(response => response.json())".to_string());
    lines.push(".then(data => console.log(data))".to_string());
    lines.push(".catch(error => console.error(error));".to_string());
    lines.join("\n")
}

/// 生成 JavaScript Axios 代码。
pub fn to_axios(parsed: &ParsedCurl) -> String {
    let headers = headers_with_cookie(parsed);
    let mut lines = vec![
        "axios({".to_string(),
        format!("  method: '{}',", parsed.method.to_lowercase()),
        format!("  url: '{}',", escape_js(&parsed.url)),
    ];
    if !headers.is_empty() {
        lines.push("  headers: {".to_string());
        for (key, value) in &headers {
            lines.push(format!("    '{}': '{}',", escape_js(key), escape_js(value)));
        }
        lines.push("  },".to_string());
    }
    if let Some(data) = &parsed.data {
        if try_parse_json(data) {
            lines.push(format!("  data: {data},"));
        } else {
            lines.push(format!("  data: '{}',", escape_js(data)));
        }
    }
    lines.push("})".to_string());
    lines.push(".then(response => console.log(response.data))".to_string());
    lines.push(".catch(error => console.error(error));".to_string());
    lines.join("\n")
}

/// 生成 Python requests 代码。
pub fn to_python_requests(parsed: &ParsedCurl) -> String {
    let mut lines = vec!["import requests".to_string(), String::new()];
    if !parsed.headers.is_empty() {
        lines.push("headers = {".to_string());
        for (key, value) in &parsed.headers {
            lines.push(format!("    '{}': '{}',", escape_js(key), escape_js(value)));
        }
        lines.push("}".to_string());
        lines.push(String::new());
    }
    if !parsed.cookies.is_empty() {
        lines.push("cookies = {".to_string());
        for (key, value) in &parsed.cookies {
            lines.push(format!("    '{}': '{}',", escape_js(key), escape_js(value)));
        }
        lines.push("}".to_string());
        lines.push(String::new());
    }
    if let Some(data) = &parsed.data {
        if try_parse_json(data) {
            lines.push(format!("data = {data}"));
        } else {
            lines.push(format!("data = '{}'", escape_js(data)));
        }
        lines.push(String::new());
    }
    let mut params: Vec<String> = Vec::new();
    if !parsed.headers.is_empty() {
        params.push("headers=headers".to_string());
    }
    if !parsed.cookies.is_empty() {
        params.push("cookies=cookies".to_string());
    }
    if let Some(data) = &parsed.data {
        if try_parse_json(data) {
            params.push("json=data".to_string());
        } else {
            params.push("data=data".to_string());
        }
    }
    if let Some(auth) = &parsed.auth {
        let (user, pass) = match auth.split_once(':') {
            Some((user, pass)) => (user, pass),
            None => (auth.as_str(), ""),
        };
        params.push(format!("auth=('{}', '{}')", escape_js(user), escape_js(pass)));
    }
    if parsed.insecure {
        params.push("verify=False".to_string());
    }
    let mut call = format!(
        "response = requests.{}('{}'",
        parsed.method.to_lowercase(),
        escape_js(&parsed.url)
    );
    if !params.is_empty() {
        call.push_str(", ");
        call.push_str(&params.join(", "));
    }
    call.push(')');
    lines.push(call);
    lines.push(String::new());
    lines.push("print(response.status_code)".to_string());
    lines.push("print(response.text)".to_string());
    lines.join("\n")
}

/// 生成 Node.js http/https 代码。
pub fn to_node_http(parsed: &ParsedCurl) -> String {
    let is_https = parsed.url.starts_with("https");
    let module = if is_https { "https" } else { "http" };
    let mut lines = vec![
        format!("const {module} = require('{module}');"),
        String::new(),
        "const options = {".to_string(),
    ];
    match url::Url::parse(&parsed.url) {
        Ok(url) => {
            let hostname = url.host_str().unwrap_or("");
            lines.push(format!("  hostname: '{}',", escape_js(hostname)));
            if let Some(port) = url.port() {
                lines.push(format!("  port: {port},"));
            }
            let mut path = url.path().to_string();
            if let Some(query) = url.query() {
                path.push('?');
                path.push_str(query);
            }
            lines.push(format!("  path: '{}',", escape_js(&path)));
        }
        Err(_) => lines.push(format!("  // URL 解析失败: {}", parsed.url)),
    }
    lines.push(format!("  method: '{}',", parsed.method));
    if !parsed.headers.is_empty() {
        lines.push("  headers: {".to_string());
        for (key, value) in &parsed.headers {
            lines.push(format!("    '{}': '{}',", escape_js(key), escape_js(value)));
        }
        lines.push("  },".to_string());
    }
    lines.push("};".to_string());
    lines.push(String::new());
    lines.push(format!("const req = {module}.request(options, (res) => {{"));
    lines.push("  let data = '';".to_string());
    lines.push("  res.on('data', chunk => data += chunk);".to_string());
    lines.push("  res.on('end', () => console.log(data));".to_string());
    lines.push("});".to_string());
    lines.push(String::new());
    lines.push("req.on('error', error => console.error(error));".to_string());
    if let Some(data) = &parsed.data {
        lines.push(String::new());
        lines.push(format!("req.write('{}');", escape_js(data)));
    }
    lines.push("req.end();".to_string());
    lines.join("\n")
}

/// 生成 PHP cURL 代码。
pub fn to_php_curl(parsed: &ParsedCurl) -> String {
    let mut lines = vec![
        "<?php".to_string(),
        "$ch = curl_init();".to_string(),
        String::new(),
        format!("curl_setopt($ch, CURLOPT_URL, '{}');", escape_js(&parsed.url)),
        "curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);".to_string(),
    ];
    if parsed.method != "GET" {
        lines.push(format!(
            "curl_setopt($ch, CURLOPT_CUSTOMREQUEST, '{}');",
            parsed.method
        ));
    }
    if !parsed.headers.is_empty() {
        lines.push(String::new());
        lines.push("$headers = array(".to_string());
        for (key, value) in &parsed.headers {
            lines.push(format!("    '{}: {}',", escape_js(key), escape_js(value)));
        }
        lines.push(");".to_string());
        lines.push("curl_setopt($ch, CURLOPT_HTTPHEADER, $headers);".to_string());
    }
    if let Some(data) = &parsed.data {
        lines.push(String::new());
        lines.push(format!(
            "curl_setopt($ch, CURLOPT_POSTFIELDS, '{}');",
            escape_js(data)
        ));
    }
    if parsed.insecure {
        lines.push(String::new());
        lines.push("curl_setopt($ch, CURLOPT_SSL_VERIFYPEER, false);".to_string());
    }
    lines.push(String::new());
    lines.push("$response = curl_exec($ch);".to_string());
    lines.push("curl_close($ch);".to_string());
    lines.push(String::new());
    lines.push("echo $response;".to_string());
    lines.push("?>".to_string());
    lines.join("\n")
}

/// 生成 Go 代码。
pub fn to_go(parsed: &ParsedCurl) -> String {
    let mut lines = vec![
        "package main".to_string(),
        String::new(),
        "import (".to_string(),
        "    \"fmt\"".to_string(),
        "    \"io/ioutil\"".to_string(),
        "    \"net/http\"".to_string(),
    ];
    if parsed.data.is_some() {
        lines.push("    \"strings\"".to_string());
    }
    lines.extend([
        ")".to_string(),
        String::new(),
        "func main() {".to_string(),
    ]);
    match &parsed.data {
        Some(data) => {
            lines.push(format!("    body := strings.NewReader(`{data}`)"));
            lines.push(format!(
                "    req, err := http.NewRequest(\"{}\", \"{}\", body)",
                parsed.method,
                escape_go(&parsed.url)
            ));
        }
        None => lines.push(format!(
            "    req, err := http.NewRequest(\"{}\", \"{}\", nil)",
            parsed.method,
            escape_go(&parsed.url)
        )),
    }
    lines.push("    if err != nil {".to_string());
    lines.push("        panic(err)".to_string());
    lines.push("    }".to_string());
    if !parsed.headers.is_empty() {
        lines.push(String::new());
        for (key, value) in &parsed.headers {
            lines.push(format!(
                "    req.Header.Set(\"{}\", \"{}\")",
                escape_go(key),
                escape_go(value)
            ));
        }
    }
    lines.extend([
        String::new(),
        "    client := &http.Client{}".to_string(),
        "    resp, err := client.Do(req)".to_string(),
        "    if err != nil {".to_string(),
        "        panic(err)".to_string(),
        "    }".to_string(),
        "    defer resp.Body.Close()".to_string(),
        String::new(),
        "    respBody, _ := ioutil.ReadAll(resp.Body)".to_string(),
        "    fmt.Println(string(respBody))".to_string(),
        "}".to_string(),
    ]);
    lines.join("\n")
}

/// 把解析结果格式化成文本，对齐参考实现 `formatParsedResult`。
pub fn format_parsed_curl(parsed: &ParsedCurl) -> String {
    let mut lines = vec![
        format!("URL: {}", parsed.url),
        format!("Method: {}", parsed.method),
    ];
    if !parsed.headers.is_empty() {
        lines.push(format!("Headers ({}):", parsed.headers.len()));
        for (key, value) in &parsed.headers {
            lines.push(format!("  {key}: {value}"));
        }
    }
    if let Some(data) = &parsed.data {
        lines.push(format!("Data: {data}"));
    }
    if !parsed.cookies.is_empty() {
        lines.push(format!("Cookies ({}):", parsed.cookies.len()));
        for (key, value) in &parsed.cookies {
            lines.push(format!("  {key}={value}"));
        }
    }
    if let Some(auth) = &parsed.auth {
        let (user, pass) = match auth.split_once(':') {
            Some((user, pass)) => (user, pass),
            None => (auth.as_str(), ""),
        };
        lines.push(format!("Auth: {user}:{}", "*".repeat(pass.chars().count())));
    }
    if parsed.insecure {
        lines.push("Insecure: true（忽略 SSL 校验）".to_string());
    }
    if parsed.compressed {
        lines.push("Compressed: true（请求压缩响应）".to_string());
    }
    if !parsed.errors.is_empty() {
        lines.push(format!("Errors: {}", parsed.errors.join("；")));
    }
    lines.join("\n")
}

/// 按输出下标生成对应代码：0 fetch，1 axios，2 Python，3 Node，4 PHP，5 Go，6 仅解析。
pub fn generate_curl_output(curl_command: &str, output_kind: usize) -> (String, ParsedCurl) {
    let parsed = parse_curl(curl_command);
    if !parsed.errors.is_empty() {
        return (format_parsed_curl(&parsed), parsed);
    }
    let output = match output_kind {
        0 => to_fetch(&parsed),
        1 => to_axios(&parsed),
        2 => to_python_requests(&parsed),
        3 => to_node_http(&parsed),
        4 => to_php_curl(&parsed),
        5 => to_go(&parsed),
        _ => format_parsed_curl(&parsed),
    };
    (output, parsed)
}

pub fn ui(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.curl;
    ui_kit::page(ui, "cURL 解析与代码生成", |ui| {
        ui_kit::input_block(
            ui,
            "cURL 命令",
            &mut st.input,
            "curl -X POST 'https://api.example.com/v1' -H 'Content-Type: application/json' -d '{\"a\":1}'",
            6,
        );
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "Fetch"),
                    (1, "Axios"),
                    (2, "Python requests"),
                    (3, "Node http"),
                    (4, "PHP cURL"),
                    (5, "Go"),
                    (6, "仅解析结果"),
                ],
            );
            if ui.button("转换").primary().clicked() {
                let (output, parsed) = generate_curl_output(&st.input, st.choice);
                if parsed.errors.is_empty() {
                    st.done(output, format!("方法 {} · 请求头 {} 个", parsed.method, parsed.headers.len()));
                } else {
                    st.done(output, format!("解析失败：{}", parsed.errors.join("；")));
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::output_block(ui, "生成代码", &mut st.output, 12);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_basic_curl() {
        let parsed = parse_curl(
            "curl -X POST 'https://api.example.com/v1' -H 'Content-Type: application/json' -d '{\"a\":1}'",
        );
        assert!(parsed.errors.is_empty());
        assert_eq!(parsed.url, "https://api.example.com/v1");
        assert_eq!(parsed.method, "POST");
        assert_eq!(
            parsed.headers,
            vec![("Content-Type".to_string(), "application/json".to_string())]
        );
        assert_eq!(parsed.data.as_deref(), Some("{\"a\":1}"));
    }

    #[test]
    fn parse_data_switches_method_and_handles_multiline() {
        let parsed = parse_curl("curl \\\n  -d 'a=1' \\\n  https://example.com/x");
        assert_eq!(parsed.method, "POST");
        assert_eq!(parsed.url, "https://example.com/x");
        let head = parse_curl("curl -I https://example.com");
        assert_eq!(head.method, "HEAD");
        let forced_get = parse_curl("curl -G https://example.com");
        assert_eq!(forced_get.method, "GET");
    }

    #[test]
    fn parse_cookie_auth_and_json_flag() {
        let parsed = parse_curl(
            "curl --json '{\"a\":1}' -b 'sid=abc; theme=dark' -u user:pass -k https://example.com",
        );
        assert_eq!(parsed.method, "POST");
        assert_eq!(
            parsed.cookies,
            vec![("sid".to_string(), "abc".to_string()), ("theme".to_string(), "dark".to_string())]
        );
        assert_eq!(parsed.auth.as_deref(), Some("user:pass"));
        assert!(parsed.insecure);
        assert!(parsed.headers.iter().any(|(key, _)| key == "Content-Type"));
    }

    #[test]
    fn parse_errors() {
        let missing_url = parse_curl("curl -X POST");
        assert_eq!(missing_url.errors, vec!["未找到 URL".to_string()]);
        let wrong_prefix = parse_curl("wget https://example.com");
        assert_eq!(wrong_prefix.errors, vec!["命令必须以 curl 开头".to_string()]);
        let empty = parse_curl("");
        assert_eq!(empty.errors, vec!["无效的 cURL 命令".to_string()]);
    }

    #[test]
    fn tokenize_handles_quotes_and_escapes() {
        assert_eq!(
            tokenize_curl(r#"-H 'A: b c' -d "{\"x\":1}" plain\ token"#),
            vec!["-H", "A: b c", "-d", "{\"x\":1}", "plain token"]
        );
        assert_eq!(tokenize_curl(r"$'a\nb'"), vec!["a\nb"]);
    }

    #[test]
    fn generate_fetch_and_axios() {
        let parsed = parse_curl("curl 'https://x.test' -H 'A: 1'");
        let fetch = to_fetch(&parsed);
        assert!(fetch.starts_with("fetch('https://x.test', {"));
        assert!(fetch.contains("    'A': '1',"));
        assert!(fetch.ends_with(".catch(error => console.error(error));"));
        let get_only = parse_curl("curl https://x.test");
        assert!(to_fetch(&get_only).starts_with("fetch('https://x.test')\n.then(response => response.json())"));
        let axios = to_axios(&parsed);
        assert!(axios.starts_with("axios({\n  method: 'get',"));
        assert!(axios.contains("  url: 'https://x.test',"));
    }

    #[test]
    fn generate_python_requests_with_auth_and_cookies() {
        let parsed = parse_curl(
            "curl -X POST https://x.test -H 'A: 1' -b 'sid=1' -d '{\"k\":1}' -u u:p -k",
        );
        let code = to_python_requests(&parsed);
        assert!(code.contains("headers = {"));
        assert!(code.contains("cookies = {"));
        assert!(code.contains("data = {\"k\":1}"));
        assert!(code.contains("response = requests.post('https://x.test', headers=headers, cookies=cookies, json=data, auth=('u', 'p'), verify=False)"));
        assert!(code.contains("print(response.status_code)"));
    }

    #[test]
    fn generate_node_php_go() {
        let parsed = parse_curl("curl -X PUT https://x.test:8443/a?b=1 -H 'A: 1' -d 'raw'");
        let node = to_node_http(&parsed);
        assert!(node.starts_with("const https = require('https');"));
        assert!(node.contains("  hostname: 'x.test',"));
        assert!(node.contains("  port: 8443,"));
        assert!(node.contains("  path: '/a?b=1',"));
        assert!(node.contains("req.write('raw');"));
        let php = to_php_curl(&parsed);
        assert!(php.starts_with("<?php\n$ch = curl_init();"));
        assert!(php.contains("curl_setopt($ch, CURLOPT_CUSTOMREQUEST, 'PUT');"));
        assert!(php.ends_with("echo $response;\n?>"));
        let go = to_go(&parsed);
        assert!(go.starts_with("package main"));
        assert!(go.contains("body := strings.NewReader(`raw`)"));
        assert!(go.contains("req.Header.Set(\"A\", \"1\")"));
    }

    #[test]
    fn format_parsed_result_masks_password() {
        let parsed = parse_curl("curl https://x.test -u user:secret");
        let text = format_parsed_curl(&parsed);
        assert!(text.contains("Auth: user:******"));
        assert!(!text.contains("secret"));
        let (output, _) = generate_curl_output("curl -X POST", 0);
        assert!(output.contains("Errors: 未找到 URL"));
    }
}
