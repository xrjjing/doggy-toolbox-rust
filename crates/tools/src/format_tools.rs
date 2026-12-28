//! 结构化格式类工具：JSON、JSON Schema、JSONPath、TOML、CSV、Markdown、SQL、表格（Excel/CSV）。
//! 语义对齐参考实现 `core-json.ts`、`core-legacy.ts` 与 Python 版 `tools_m31_utils.js`。

use cpui::Ui;
use regex::Regex;
use serde_json::{Map, Value};

use crate::ui_kit::{self, Snapshot, TextState};
use crate::util::{json_pretty, split_lines};

#[derive(Default)]
pub struct State {
    /// choice: 0 格式化，1 校验，2 压缩，3 一键修复，4 字段升序，5 字段降序，6 转义，7 反转义；
    /// flag: 使用 Tab 缩进。
    pub json: TextState,
    /// flag: schema 中输出 required。
    pub json_schema: TextState,
    /// param: JSONPath 表达式。
    pub jsonpath: TextState,
    pub toml: TextState,
    /// choice: 0 CSV -> JSON，1 JSON -> CSV；param: 分隔符。
    pub csv: TextState,
    pub markdown: TextState,
    /// choice: 0 格式化，1 压缩，2 提取表名。
    pub sql: TextState,
    /// choice: 0 表格 -> JSON（对象），1 表格 -> JSON（数组），2 JSON -> CSV，3 表格 -> TSV；
    /// flag: 首行为表头；param: 分隔符（留空自动识别）。
    pub excel: TextState,
    /// 表格列类型配置：按列顺序以逗号分隔，`number` / `boolean`，其余按 `string` 处理（对应 M31 `columnTypes`）。
    pub excel_column_types: String,
}

// ===================== JSON =====================

fn indent_of(use_tab: bool) -> &'static str {
    if use_tab { "\t" } else { "  " }
}

/// 从 serde_json 错误中提取行号（已自带行/列信息）。
fn json_error_line(error: &serde_json::Error) -> Option<usize> {
    let line = error.line();
    if line == 0 { None } else { Some(line) }
}

/// 格式化 JSON。
pub fn format_json(text: &str, indent: &str) -> Result<String, String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let value: Value = serde_json::from_str(raw).map_err(|error| describe_json_error(&error))?;
    Ok(json_pretty(&value, indent))
}

fn describe_json_error(error: &serde_json::Error) -> String {
    match json_error_line(error) {
        Some(line) => format!("第 {line} 行: {error}"),
        None => error.to_string(),
    }
}

/// 校验 JSON，返回错误描述（含行号）。
pub fn validate_json(text: &str) -> Result<(), String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Ok(());
    }
    serde_json::from_str::<Value>(raw)
        .map(|_| ())
        .map_err(|error| describe_json_error(&error))
}

/// 压缩 JSON 为单行。
pub fn minify_json(text: &str) -> Result<String, String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let value: Value = serde_json::from_str(raw).map_err(|error| describe_json_error(&error))?;
    Ok(value.to_string())
}

/// 一键修复常见 JSON 错误，返回 (结果, 修复项列表)。
pub fn advanced_fix_json(text: &str) -> (String, Vec<String>, Option<String>) {
    let mut fixes: Vec<String> = Vec::new();
    let mut value = text.trim().to_string();
    if value.is_empty() {
        return (value, fixes, None);
    }

    let line_comment = Regex::new(r"//[^\n]*").expect("固定正则");
    if line_comment.is_match(&value) {
        value = line_comment.replace_all(&value, "").to_string();
        fixes.push("移除单行注释".to_string());
    }
    let block_comment = Regex::new(r"/\*[\s\S]*?\*/").expect("固定正则");
    if block_comment.is_match(&value) {
        value = block_comment.replace_all(&value, "").to_string();
        fixes.push("移除块注释".to_string());
    }
    let trailing_comma = Regex::new(r",(\s*[}\]])").expect("固定正则");
    if trailing_comma.is_match(&value) {
        value = trailing_comma.replace_all(&value, "$1").to_string();
        fixes.push("移除尾部逗号".to_string());
    }
    let single_quote = Regex::new(r"'([^'\\]*(?:\\.[^'\\]*)*)'").expect("固定正则");
    if single_quote.is_match(&value) {
        value = single_quote.replace_all(&value, "\"$1\"").to_string();
        fixes.push("单引号转双引号".to_string());
    }
    let unquoted_key =
        Regex::new(r#"([{,]\s*)([a-zA-Z_$][a-zA-Z0-9_$]*)(\s*:)"#).expect("固定正则");
    if unquoted_key.is_match(&value) {
        value = unquoted_key.replace_all(&value, "$1\"$2\"$3").to_string();
        fixes.push("为键名添加引号".to_string());
    }
    let invalid_literal =
        Regex::new(r":\s*(undefined|NaN|Infinity|-Infinity)\b").expect("固定正则");
    if invalid_literal.is_match(&value) {
        for (pattern, replacement) in [
            (r":\s*undefined\b", ": null"),
            (r":\s*NaN\b", ": null"),
            (r":\s*-?Infinity\b", ": null"),
        ] {
            value = Regex::new(pattern)
                .expect("固定正则")
                .replace_all(&value, replacement)
                .to_string();
        }
        fixes.push("替换 undefined/NaN/Infinity 为 null".to_string());
    }

    let open_braces = value.matches('{').count();
    let close_braces = value.matches('}').count();
    if open_braces > close_braces {
        value.push_str(&"}".repeat(open_braces - close_braces));
        fixes.push("补全缺失的 }".to_string());
    }
    let open_brackets = value.matches('[').count();
    let close_brackets = value.matches(']').count();
    if open_brackets > close_brackets {
        value.push_str(&"]".repeat(open_brackets - close_brackets));
        fixes.push("补全缺失的 ]".to_string());
    }

    let double_comma = Regex::new(r",(\s*,)+").expect("固定正则");
    if Regex::new(r",\s*,").expect("固定正则").is_match(&value) {
        value = double_comma.replace_all(&value, ",").to_string();
        fixes.push("移除多余逗号".to_string());
    }
    let leading_comma = Regex::new(r"([{\[])\s*,").expect("固定正则");
    if leading_comma.is_match(&value) {
        value = leading_comma.replace_all(&value, "$1").to_string();
        fixes.push("移除开头逗号".to_string());
    }

    value = value.trim().to_string();
    let error = serde_json::from_str::<Value>(&value)
        .err()
        .map(|err| describe_json_error(&err));
    (value, fixes, error)
}

/// 按字段名递归排序对象键。
fn sort_object_keys(value: Value, descending: bool) -> Value {
    match value {
        Value::Array(items) => {
            Value::Array(items.into_iter().map(|item| sort_object_keys(item, descending)).collect())
        }
        Value::Object(map) => {
            let mut keys: Vec<String> = map.keys().cloned().collect();
            if descending {
                keys.sort_by(|a, b| b.cmp(a));
            } else {
                keys.sort();
            }
            let mut sorted = Map::new();
            for key in keys {
                let child = map.get(&key).cloned().unwrap_or(Value::Null);
                sorted.insert(key, sort_object_keys(child, descending));
            }
            Value::Object(sorted)
        }
        other => other,
    }
}

/// 字段排序并格式化输出。
pub fn sort_json_fields(text: &str, descending: bool, indent: &str) -> Result<String, String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    let value: Value = serde_json::from_str(raw).map_err(|error| describe_json_error(&error))?;
    Ok(json_pretty(&sort_object_keys(value, descending), indent))
}

/// 转义为 JSON 字符串内部形式（不含首尾引号）。
pub fn escape_json(text: &str) -> String {
    let quoted = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    quoted[1..quoted.len() - 1].to_string()
}

/// 反转义 JSON 字符串内容。
pub fn unescape_json(text: &str) -> Result<String, String> {
    if text.is_empty() {
        return Ok(String::new());
    }
    serde_json::from_str::<String>(&format!("\"{text}\""))
        .map_err(|error| format!("反转义失败: {error}"))
}

// ===================== JSON Schema =====================

/// 从样例推断 JSON Schema。
pub fn infer_json_schema(text: &str, required: bool) -> Result<String, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| describe_json_error(&error))?;
    let mut root = Map::new();
    root.insert(
        "$schema".to_string(),
        Value::String("https://json-schema.org/draft/2020-12/schema".to_string()),
    );
    if let Value::Object(schema) = infer_schema(&value, required) {
        for (key, item) in schema {
            root.insert(key, item);
        }
    }
    Ok(json_pretty(&Value::Object(root), "  "))
}

fn infer_schema(value: &Value, required: bool) -> Value {
    match value {
        Value::Array(items) => {
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String("array".to_string()));
            let items_schema = match items.first() {
                Some(first) => infer_schema(first, required),
                None => Value::Object(Map::new()),
            };
            map.insert("items".to_string(), items_schema);
            Value::Object(map)
        }
        Value::Object(object) => {
            let mut properties = Map::new();
            for (key, child) in object {
                properties.insert(key.clone(), infer_schema(child, required));
            }
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String("object".to_string()));
            map.insert("properties".to_string(), Value::Object(properties));
            if required {
                let keys: Vec<Value> = object.keys().cloned().map(Value::String).collect();
                map.insert("required".to_string(), Value::Array(keys));
            }
            Value::Object(map)
        }
        Value::Null => {
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String("null".to_string()));
            Value::Object(map)
        }
        other => {
            let kind = match other {
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                _ => "unknown",
            };
            let mut map = Map::new();
            map.insert("type".to_string(), Value::String(kind.to_string()));
            Value::Object(map)
        }
    }
}

// ===================== JSONPath =====================

/// 轻量 JSONPath 查询：支持 `$.a.b`、数组下标 `[0]` 与 `*` 通配。
pub fn query_json_path(input: &str, expression: &str) -> Result<Vec<Value>, String> {
    let root: Value =
        serde_json::from_str(input).map_err(|error| describe_json_error(&error))?;
    let expr = if expression.trim().is_empty() {
        "$"
    } else {
        expression.trim()
    };
    if expr == "$" {
        return Ok(vec![root]);
    }
    if !expr.starts_with('$') {
        return Err("JSONPath 必须以 $ 开头".to_string());
    }

    // 把 [N] / [*] 统一成 .N / .*，再逐段解析
    let bracket = Regex::new(r"\[(\d+|\*)]").expect("固定正则");
    let normalized = bracket.replace_all(&expr[1..], ".$1");
    let tokens: Vec<String> = normalized
        .split('.')
        .filter(|token| !token.is_empty())
        .map(|token| {
            if token.chars().all(|c| c.is_ascii_digit()) {
                format!("[{token}]")
            } else {
                token.to_string()
            }
        })
        .collect();

    let mut current = vec![root];
    for token in tokens {
        let mut next = Vec::new();
        for value in &current {
            next.extend(resolve_json_path_token(value, &token));
        }
        current = next;
    }
    Ok(current)
}

fn resolve_json_path_token(value: &Value, token: &str) -> Vec<Value> {
    if token == "*" {
        return match value {
            Value::Array(items) => items.clone(),
            Value::Object(map) => map.values().cloned().collect(),
            _ => Vec::new(),
        };
    }
    if let Some(inner) = token.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
        let Value::Array(items) = value else {
            return Vec::new();
        };
        if inner == "*" {
            return items.clone();
        }
        return match inner.parse::<usize>() {
            Ok(index) => items.get(index).cloned().into_iter().collect(),
            Err(_) => Vec::new(),
        };
    }
    match value {
        Value::Object(map) => map.get(token).cloned().into_iter().collect(),
        _ => Vec::new(),
    }
}

// ===================== TOML =====================

/// 解析常见 TOML key/value 与 section 为 JSON 文本。
pub fn parse_toml(input: &str) -> String {
    let mut root = Map::new();
    let mut path: Vec<String> = Vec::new();
    for line in split_lines(input) {
        // 去掉行内注释；参考实现同样不做字符串内的 # 保护
        let without_comment = match line.find('#') {
            Some(index) => &line[..index],
            None => line,
        };
        let trimmed = without_comment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(section) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            path = section.split('.').map(|part| part.to_string()).collect();
            continue;
        }
        let Some(equal_index) = trimmed.find('=') else {
            continue;
        };
        let key = trimmed[..equal_index].trim().to_string();
        let value = parse_toml_value(trimmed[equal_index + 1..].trim());
        set_nested_value(&mut root, &path, key, value);
    }
    json_pretty(&Value::Object(root), "  ")
}

fn parse_toml_value(raw: &str) -> Value {
    let value = raw.trim();
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        return Value::String(value[1..value.len() - 1].replace("\\\"", "\""));
    }
    if value.eq_ignore_ascii_case("true") {
        return Value::Bool(true);
    }
    if value.eq_ignore_ascii_case("false") {
        return Value::Bool(false);
    }
    if let Ok(int) = value.parse::<i64>() {
        return Value::Number(int.into());
    }
    if let Ok(float) = value.parse::<f64>() {
        return Value::Number(
            serde_json::Number::from_f64(float).unwrap_or_else(|| serde_json::Number::from(0)),
        );
    }
    if value.starts_with('[') && value.ends_with(']') {
        let inner = &value[1..value.len() - 1];
        let items: Vec<Value> = inner
            .split(',')
            .map(|item| parse_toml_value(item.trim()))
            .collect();
        return Value::Array(items);
    }
    Value::String(value.to_string())
}

fn set_nested_value(target: &mut Map<String, Value>, path: &[String], key: String, value: Value) {
    let mut cursor = target;
    for part in path {
        let needs_object = !matches!(cursor.get(part), Some(Value::Object(_)));
        if needs_object {
            cursor.insert(part.clone(), Value::Object(Map::new()));
        }
        cursor = match cursor.get_mut(part) {
            Some(Value::Object(map)) => map,
            _ => unreachable!("上面刚保证是对象"),
        };
    }
    cursor.insert(key, value);
}

// ===================== CSV =====================

/// 解析一行 CSV（支持引号包裹与双引号转义）。
pub fn parse_csv_line(line: &str, delimiter: char) -> Vec<String> {
    let chars: Vec<char> = line.chars().collect();
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        let next = chars.get(index + 1).copied();
        if ch == '"' && quoted && next == Some('"') {
            current.push('"');
            index += 2;
            continue;
        }
        if ch == '"' {
            quoted = !quoted;
        } else if ch == delimiter && !quoted {
            cells.push(std::mem::take(&mut current));
        } else {
            current.push(ch);
        }
        index += 1;
    }
    cells.push(current);
    cells
}

/// 仅在必要时给 CSV 单元格补引号。
pub fn quote_csv_cell(value: &str, delimiter: char) -> String {
    if !value.contains([',', '"', '\r', '\n']) && !value.contains(delimiter) {
        value.to_string()
    } else {
        format!("\"{}\"", value.replace('"', "\"\""))
    }
}

/// CSV -> JSON 数组文本，首行作为表头。
pub fn csv_to_json(input: &str, delimiter: char) -> Result<String, String> {
    let lines: Vec<&str> = split_lines(input)
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if lines.is_empty() {
        return Ok("[]".to_string());
    }
    let headers: Vec<String> = parse_csv_line(lines[0], delimiter)
        .into_iter()
        .map(|header| header.trim().to_string())
        .collect();
    let mut rows = Vec::new();
    for line in &lines[1..] {
        let cells = parse_csv_line(line, delimiter);
        let mut object = Map::new();
        for (index, header) in headers.iter().enumerate() {
            let key = if header.is_empty() {
                format!("col_{}", index + 1)
            } else {
                header.clone()
            };
            object.insert(
                key,
                Value::String(cells.get(index).cloned().unwrap_or_default()),
            );
        }
        rows.push(Value::Object(object));
    }
    Ok(json_pretty(&Value::Array(rows), "  "))
}

/// JSON（对象或对象数组）-> CSV 文本，表头取字段并集。
pub fn json_to_csv(input: &str, delimiter: char) -> Result<String, String> {
    let value: Value = serde_json::from_str(input).map_err(|error| describe_json_error(&error))?;
    let rows: Vec<&Value> = match &value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    let objects: Vec<&Map<String, Value>> = rows
        .iter()
        .filter_map(|row| row.as_object())
        .collect();
    let mut headers: Vec<String> = Vec::new();
    for object in &objects {
        for key in object.keys() {
            if !headers.contains(key) {
                headers.push(key.clone());
            }
        }
    }
    let delim = delimiter.to_string();
    let mut lines = vec![headers
        .iter()
        .map(|header| quote_csv_cell(header, delimiter))
        .collect::<Vec<_>>()
        .join(&delim)];
    for object in &objects {
        let line = headers
            .iter()
            .map(|header| {
                let cell = match object.get(header) {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(other) => other.to_string(),
                };
                quote_csv_cell(&cell, delimiter)
            })
            .collect::<Vec<_>>()
            .join(&delim);
        lines.push(line);
    }
    Ok(lines.join("\n"))
}

// ===================== Markdown =====================

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Markdown 转 HTML（只做只读预览需要的常见语法）。
pub fn markdown_to_html(markdown: &str) -> String {
    let mut html: Vec<String> = Vec::new();
    let mut list_type: Option<&'static str> = None;
    let mut in_code = false;
    let mut code_buffer: Vec<String> = Vec::new();

    let close_list = |html: &mut Vec<String>, list_type: &mut Option<&'static str>| {
        if let Some(kind) = list_type.take() {
            html.push(format!("</{kind}>"));
        }
    };
    let flush_code = |html: &mut Vec<String>, code_buffer: &mut Vec<String>| {
        html.push(format!("<pre><code>{}</code></pre>", escape_html(&code_buffer.join("\n"))));
        code_buffer.clear();
    };

    let heading = Regex::new(r"^(#{1,6})\s+(.*)$").expect("固定正则");
    let bullet = Regex::new(r"^\s*[-*]\s+(.*)$").expect("固定正则");
    let ordered = Regex::new(r"^\s*\d+\.\s+(.*)$").expect("固定正则");

    for line in split_lines(markdown) {
        if line.trim().starts_with("```") {
            close_list(&mut html, &mut list_type);
            if in_code {
                flush_code(&mut html, &mut code_buffer);
                in_code = false;
            } else {
                in_code = true;
                code_buffer.clear();
            }
            continue;
        }
        if in_code {
            code_buffer.push(line.to_string());
            continue;
        }
        if let Some(caps) = heading.captures(line) {
            close_list(&mut html, &mut list_type);
            let level = caps[1].len();
            html.push(format!("<h{level}>{}</h{level}>", escape_html(&caps[2])));
        } else if let Some(caps) = bullet.captures(line) {
            if list_type != Some("ul") {
                close_list(&mut html, &mut list_type);
                html.push("<ul>".to_string());
                list_type = Some("ul");
            }
            html.push(format!("<li>{}</li>", escape_html(&caps[1])));
        } else if let Some(caps) = ordered.captures(line) {
            if list_type != Some("ol") {
                close_list(&mut html, &mut list_type);
                html.push("<ol>".to_string());
                list_type = Some("ol");
            }
            html.push(format!("<li>{}</li>", escape_html(&caps[1])));
        } else if !line.trim().is_empty() {
            close_list(&mut html, &mut list_type);
            html.push(format!("<p>{}</p>", escape_html(line)));
        } else {
            close_list(&mut html, &mut list_type);
        }
    }
    close_list(&mut html, &mut list_type);
    if in_code {
        flush_code(&mut html, &mut code_buffer);
    }
    let joined = html.join("\n");
    let bold = Regex::new(r"\*\*(.*?)\*\*").expect("固定正则");
    let code = Regex::new(r"`([^`]+)`").expect("固定正则");
    let joined = bold.replace_all(&joined, "<strong>$1</strong>").to_string();
    code.replace_all(&joined, "<code>$1</code>").to_string()
}

// ===================== SQL =====================

const SQL_KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "group by",
    "order by",
    "having",
    "limit",
    "offset",
    "inner join",
    "left join",
    "right join",
    "full join",
    "join",
    "values",
    "set",
    "insert into",
    "update",
    "delete from",
];

/// 关键字驱动的 SQL 格式化。
pub fn format_sql(input: &str) -> String {
    let compact: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut sql = compact.trim().to_string();
    if sql.is_empty() {
        return String::new();
    }
    for keyword in SQL_KEYWORDS {
        let pattern = keyword.replace(' ', r"\s+");
        let regex = Regex::new(&format!(r"(?i)\b{pattern}\b")).expect("关键字正则");
        sql = regex
            .replace_all(&sql, format!("\n{}", keyword.to_uppercase()))
            .to_string();
    }
    let comma = Regex::new(r",\s*").expect("固定正则");
    let sql = comma.replace_all(&sql, ",\n  ").to_string();
    let open = Regex::new(r"\(\s*").expect("固定正则");
    let sql = open.replace_all(&sql, "(\n  ").to_string();
    let close = Regex::new(r"\s*\)").expect("固定正则");
    close.replace_all(&sql, "\n)").trim().to_string()
}

/// 去除注释并压缩空白的 SQL 压缩。
pub fn minify_sql(input: &str) -> String {
    let line_comment = Regex::new(r"--[^\n]*").expect("固定正则");
    let without_comments = line_comment.replace_all(input, "");
    let block_comment = Regex::new(r"/\*[\s\S]*?\*/").expect("固定正则");
    let without_block = block_comment.replace_all(&without_comments, "");
    without_block.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 启发式提取 SQL 中出现的表名。
pub fn extract_sql_tables(input: &str) -> Vec<String> {
    let pattern = Regex::new(r#"(?i)\b(?:from|join|update|into)\s+([`"\[]?[\w.]+[`"\]]?)"#)
        .expect("固定正则");
    let mut tables: Vec<String> = Vec::new();
    for caps in pattern.captures_iter(input) {
        let raw = caps[1].trim_matches(['`', '"', '[', ']']).to_string();
        if !raw.is_empty() && !tables.contains(&raw) {
            tables.push(raw);
        }
    }
    tables
}

// ===================== 表格（Excel / CSV 转换，Python 版补齐） =====================

/// 从首行推断分隔符：`,`、Tab、`;`、`|` 中出现最多者。
pub fn detect_delimiter(text: &str) -> char {
    let first_line = split_lines(text)
        .into_iter()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut best = ',';
    let mut best_count = 0usize;
    for candidate in [',', '\t', ';', '|'] {
        let count = first_line.chars().filter(|c| *c == candidate).count();
        if count > best_count {
            best_count = count;
            best = candidate;
        }
    }
    best
}

/// 解析表格文本为二维数组；分隔符为空时自动识别。
pub fn parse_table_data(text: &str, delimiter: Option<char>) -> Vec<Vec<String>> {
    let raw = text.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    let delim = delimiter.unwrap_or_else(|| detect_delimiter(raw));
    split_lines(raw)
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| parse_csv_line(line, delim))
        .collect()
}

/// 单元格按类型转换：`number` / `boolean`，无法转换时保留原文。
pub fn convert_cell_value(value: &str, kind: &str) -> Value {
    let trimmed = value.trim();
    match kind {
        "number" => {
            if trimmed.is_empty() {
                return Value::Null;
            }
            // 整数优先成整型，保证 JSON 输出是 1 而不是 1.0（对齐 JS Number 语义）
            if let Ok(integer) = trimmed.parse::<i64>() {
                return Value::Number(integer.into());
            }
            match trimmed.parse::<f64>() {
                Ok(number) => serde_json::Number::from_f64(number)
                    .map(Value::Number)
                    .unwrap_or_else(|| Value::String(trimmed.to_string())),
                Err(_) => Value::String(trimmed.to_string()),
            }
        }
        "boolean" => match trimmed.to_lowercase().as_str() {
            "true" | "1" | "yes" => Value::Bool(true),
            "false" | "0" | "no" => Value::Bool(false),
            _ => Value::String(trimmed.to_string()),
        },
        _ => Value::String(trimmed.to_string()),
    }
}

/// 解析列类型配置：按列顺序逗号分隔；留空表示不指定（全部按字符串）。
pub fn parse_column_types(spec: &str) -> Vec<String> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    trimmed
        .split(',')
        .map(|item| match item.trim().to_lowercase().as_str() {
            "number" => "number".to_string(),
            "boolean" => "boolean".to_string(),
            _ => "string".to_string(),
        })
        .collect()
}

/// 表格工具统一转换入口：界面按钮与测试共用，保证列类型配置真正落到 M31 算法上。
///
/// `choice`：0 表格 -> JSON 对象，1 表格 -> JSON 数组，2 JSON -> CSV，3 表格 -> TSV。
/// 输入非法 JSON 时返回带行号的错误；成功时返回 `(结果文本, 附加说明)`。
pub fn convert_excel(
    input: &str,
    choice: usize,
    has_header: bool,
    delimiter_spec: &str,
    column_types_spec: &str,
) -> Result<(String, String), String> {
    match choice {
        0 | 1 | 3 => {
            let delimiter = if delimiter_spec.trim().is_empty() {
                None
            } else {
                Some(delimiter_from(delimiter_spec))
            };
            let data = parse_table_data(input, delimiter);
            let effective = delimiter.unwrap_or_else(|| detect_delimiter(input));
            let mut extra = format!(
                "识别分隔符：{}，共 {} 行",
                match effective {
                    '\t' => "Tab".to_string(),
                    other => other.to_string(),
                },
                data.len()
            );
            match choice {
                0 | 1 => {
                    let column_types = parse_column_types(column_types_spec);
                    if !column_types.is_empty() {
                        extra.push_str(&format!("，列类型：{column_types_spec}"));
                    }
                    let value = table_to_json(&data, has_header, choice == 0, &column_types);
                    Ok((json_pretty(&value, "  "), extra))
                }
                _ => Ok((table_to_text_csv(&data, '\t'), extra)),
            }
        }
        _ => serde_json::from_str::<Value>(input)
            .map_err(|error| describe_json_error(&error))
            .map(|value| {
                let rows = json_to_table(&value);
                let delimiter = if delimiter_spec.trim().is_empty() {
                    ','
                } else {
                    delimiter_from(delimiter_spec)
                };
                (
                    table_to_text_csv(&rows, delimiter),
                    format!("共 {} 行", rows.len()),
                )
            }),
    }
}

/// 表格二维数组转 JSON：`as_objects` 时用表头映射为对象，否则按数组输出。
pub fn table_to_json(
    data: &[Vec<String>],
    has_header: bool,
    as_objects: bool,
    column_types: &[String],
) -> Value {
    if data.is_empty() {
        return Value::Array(Vec::new());
    }
    let (headers, rows): (Vec<String>, &[Vec<String>]) = if has_header {
        (data[0].clone(), &data[1..])
    } else {
        let col_count = data.iter().map(Vec::len).max().unwrap_or(0);
        (
            (0..col_count).map(|index| format!("col{index}")).collect(),
            data,
        )
    };
    let mut result = Vec::new();
    for row in rows {
        if as_objects {
            let mut object = Map::new();
            for (index, header) in headers.iter().enumerate() {
                let cell = row.get(index).map(String::as_str).unwrap_or("");
                let kind = column_types.get(index).map(String::as_str).unwrap_or("string");
                object.insert(header.clone(), convert_cell_value(cell, kind));
            }
            result.push(Value::Object(object));
        } else {
            let converted: Vec<Value> = row
                .iter()
                .enumerate()
                .map(|(index, cell)| {
                    let kind = column_types.get(index).map(String::as_str).unwrap_or("string");
                    convert_cell_value(cell, kind)
                })
                .collect();
            result.push(Value::Array(converted));
        }
    }
    Value::Array(result)
}

/// JSON 数组转表格二维数组：数组元素按单列，对象按首条键集合生成表头。
pub fn json_to_table(value: &Value) -> Vec<Vec<String>> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let Some(first) = items.first() else {
        return Vec::new();
    };
    if first.is_array() {
        return items
            .iter()
            .map(|row| match row {
                Value::Array(cells) => cells.iter().map(cell_to_text).collect(),
                other => vec![cell_to_text(other)],
            })
            .collect();
    }
    if let Value::Object(first_object) = first {
        let keys: Vec<String> = first_object.keys().cloned().collect();
        let mut rows = vec![keys.clone()];
        for item in items {
            let row = keys
                .iter()
                .map(|key| match item.get(key) {
                    None | Some(Value::Null) => String::new(),
                    Some(other) => cell_to_text(other),
                })
                .collect();
            rows.push(row);
        }
        return rows;
    }
    items.iter().map(|item| vec![cell_to_text(item)]).collect()
}

fn cell_to_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// 表格二维数组序列化为 CSV / TSV 文本。
pub fn table_to_text_csv(data: &[Vec<String>], delimiter: char) -> String {
    data.iter()
        .map(|row| {
            row.iter()
                .map(|cell| {
                    if cell.contains(delimiter)
                        || cell.contains('"')
                        || cell.contains('\n')
                        || cell.contains('\r')
                    {
                        format!("\"{}\"", cell.replace('"', "\"\""))
                    } else {
                        cell.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join(&delimiter.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// ===================== 界面 =====================

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "json" => ui_json(ui, state),
        "json-schema" => ui_json_schema(ui, state),
        "jsonpath" => ui_json_path(ui, state),
        "toml" => ui_toml(ui, state),
        "csv" => ui_csv(ui, state),
        "markdown" => ui_markdown(ui, state),
        "sql" => ui_sql(ui, state),
        "excel" => ui_excel(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "json" => state.json.snapshot(),
        "json-schema" => state.json_schema.snapshot(),
        "jsonpath" => state.jsonpath.snapshot(),
        "toml" => state.toml.snapshot(),
        "csv" => state.csv.snapshot(),
        "markdown" => state.markdown.snapshot(),
        "sql" => state.sql.snapshot(),
        "excel" => {
            let mut snapshot = state.excel.snapshot();
            if !state.excel_column_types.trim().is_empty() {
                snapshot
                    .input
                    .push_str(&format!("\n列类型：{}", state.excel_column_types));
            }
            snapshot
        }
        _ => Snapshot::default(),
    }
}

fn ui_json(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.json;
    ui_kit::page(ui, "JSON 工具", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "格式化"),
                    (1, "校验"),
                    (2, "压缩"),
                    (3, "一键修复"),
                    (4, "字段升序"),
                    (5, "字段降序"),
                    (6, "转义"),
                    (7, "反转义"),
                ],
            );
            ui.checkbox(&mut st.flag, "Tab 缩进");
            if ui.button("执行").primary().clicked() {
                let indent = indent_of(st.flag);
                let result: Result<(String, String), String> = match st.choice {
                    0 => format_json(&st.input, indent).map(|text| (text, String::new())),
                    1 => validate_json(&st.input).map(|_| ("JSON 合法".to_string(), String::new())),
                    2 => minify_json(&st.input).map(|text| (text, String::new())),
                    3 => {
                        let (result, fixes, error) = advanced_fix_json(&st.input);
                        match error {
                            Some(err) => Err(format!("修复后仍无法解析：{err}")),
                            None => Ok((
                                result,
                                if fixes.is_empty() {
                                    "没有发现可修复项".to_string()
                                } else {
                                    format!("已修复：{}", fixes.join("、"))
                                },
                            )),
                        }
                    }
                    4 => sort_json_fields(&st.input, false, indent).map(|text| (text, String::new())),
                    5 => sort_json_fields(&st.input, true, indent).map(|text| (text, String::new())),
                    6 => Ok((escape_json(&st.input), String::new())),
                    _ => unescape_json(&st.input).map(|text| (text, String::new())),
                };
                match result {
                    Ok((output, extra)) => st.done(output, extra),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "粘贴 JSON 文本", 7);
        ui_kit::output_block(ui, "结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_json_schema(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.json_schema;
    ui_kit::page(ui, "JSON Schema 推断", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.checkbox(&mut st.flag, "输出 required");
            if ui.button("推断").primary().clicked() {
                match infer_json_schema(&st.input, st.flag) {
                    Ok(output) => st.done(output, ""),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入 JSON 样例", &mut st.input, "{\"id\": 1, \"name\": \"a\"}", 6);
        ui_kit::output_block(ui, "Schema", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_json_path(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.jsonpath;
    if st.param.is_empty() {
        st.param = "$".to_string();
    }
    ui_kit::page(ui, "JSONPath 查询", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.text("表达式").text_sm().muted();
            ui.text_input(&mut st.param).w(240).placeholder("$.items[*].name");
            if ui.button("查询").primary().clicked() {
                match query_json_path(&st.input, &st.param) {
                    Ok(values) => {
                        let output = json_pretty(&Value::Array(values.clone()), "  ");
                        st.done(output, format!("命中 {} 项", values.len()));
                    }
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入 JSON", &mut st.input, "粘贴 JSON 文本", 6);
        ui_kit::output_block(ui, "结果", &mut st.output, 7);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_toml(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.toml;
    ui_kit::page(ui, "TOML 解析", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("解析为 JSON").primary().clicked() {
                let output = parse_toml(&st.input);
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入 TOML", &mut st.input, "[server]\nport = 8080", 7);
        ui_kit::output_block(ui, "JSON", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn delimiter_from(param: &str) -> char {
    match param.trim() {
        "" => ',',
        "\\t" | "\t" | "tab" | "TAB" => '\t',
        ";" => ';',
        "|" => '|',
        other => other.chars().next().unwrap_or(','),
    }
}

fn ui_csv(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.csv;
    ui_kit::page(ui, "CSV 互转", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "CSV -> JSON"), (1, "JSON -> CSV")],
            );
            ui.text("分隔符").text_sm().muted();
            ui.text_input(&mut st.param).w(64).placeholder(",");
            if ui.button("转换").primary().clicked() {
                let delimiter = delimiter_from(&st.param);
                let result = if st.choice == 0 {
                    csv_to_json(&st.input, delimiter)
                } else {
                    json_to_csv(&st.input, delimiter)
                };
                match result {
                    Ok(output) => st.done(output, ""),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "name,age\nAda,36", 6);
        ui_kit::output_block(ui, "结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_markdown(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.markdown;
    ui_kit::page(ui, "Markdown 预览", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("转 HTML").primary().clicked() {
                let output = markdown_to_html(&st.input);
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制 HTML", &st.output.clone());
        });
        ui_kit::input_block(ui, "Markdown", &mut st.input, "# 标题\n- 列表项", 7);
        ui_kit::output_block(ui, "HTML", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_sql(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.sql;
    ui_kit::page(ui, "SQL 工具", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "格式化"), (1, "压缩"), (2, "提取表名")],
            );
            if ui.button("执行").primary().clicked() {
                let output = match st.choice {
                    0 => format_sql(&st.input),
                    1 => minify_sql(&st.input),
                    _ => extract_sql_tables(&st.input).join("\n"),
                };
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "SQL", &mut st.input, "select * from users where id = 1", 7);
        ui_kit::output_block(ui, "结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_excel(ui: &mut Ui<'_>, state: &mut State) {
    let column_types = &mut state.excel_column_types;
    let st = &mut state.excel;
    ui_kit::page(ui, "表格 / Excel 转换", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "表格 -> JSON 对象"),
                    (1, "表格 -> JSON 数组"),
                    (2, "JSON -> CSV"),
                    (3, "表格 -> TSV"),
                ],
            );
            ui.checkbox(&mut st.flag, "首行为表头");
            ui.text("分隔符").text_sm().muted();
            ui.text_input(&mut st.param).w(64).placeholder("自动");
            ui.text("列类型").text_sm().muted();
            ui.text_input(column_types)
                .w(120)
                .placeholder("number,boolean");
            if ui.button("转换").primary().clicked() {
                let result = convert_excel(
                    &st.input,
                    st.choice,
                    st.flag,
                    &st.param,
                    column_types,
                );
                match result {
                    Ok((output, extra)) => st.done(output, extra),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "name,age\nAda,36", 7);
        ui_kit::output_block(ui, "结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_and_minify_json() {
        assert_eq!(
            format_json("{\"a\":1}", "  ").unwrap(),
            "{\n  \"a\": 1\n}"
        );
        assert_eq!(minify_json("{\n  \"a\": 1\n}").unwrap(), "{\"a\":1}");
        assert!(validate_json("{a:1}").is_err());
        assert!(validate_json("{\"a\":1}").is_ok());
    }

    #[test]
    fn fix_json_handles_comments_and_keys() {
        let (result, fixes, error) = advanced_fix_json("{a: 1, // 注释\n}");
        assert!(error.is_none(), "error: {error:?}");
        assert!(fixes.iter().any(|item| item == "为键名添加引号"));
        assert!(fixes.iter().any(|item| item == "移除单行注释"));
        let parsed: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed["a"], 1);
    }

    #[test]
    fn sort_json_fields_is_recursive() {
        let sorted = sort_json_fields("{\"b\":{\"y\":1,\"x\":2},\"a\":3}", false, "  ").unwrap();
        assert_eq!(
            sorted,
            "{\n  \"a\": 3,\n  \"b\": {\n    \"x\": 2,\n    \"y\": 1\n  }\n}"
        );
    }

    #[test]
    fn escape_and_unescape_json() {
        assert_eq!(escape_json("a\"b\n"), "a\\\"b\\n");
        assert_eq!(unescape_json("a\\\"b\\n").unwrap(), "a\"b\n");
    }

    #[test]
    fn infer_schema_matches_reference_shape() {
        let schema = infer_json_schema("{\"id\":1,\"tags\":[\"a\"]}", true).unwrap();
        let value: Value = serde_json::from_str(&schema).unwrap();
        assert_eq!(value["$schema"], "https://json-schema.org/draft/2020-12/schema");
        assert_eq!(value["type"], "object");
        assert_eq!(value["properties"]["id"]["type"], "number");
        assert_eq!(value["properties"]["tags"]["items"]["type"], "string");
        assert_eq!(value["required"][0], "id");
    }

    #[test]
    fn json_path_supports_index_wildcard() {
        let input = "{\"items\":[{\"name\":\"a\"},{\"name\":\"b\"}]}";
        let values = query_json_path(input, "$.items[*].name").unwrap();
        assert_eq!(values, vec![Value::String("a".into()), Value::String("b".into())]);
        let single = query_json_path(input, "$.items[1].name").unwrap();
        assert_eq!(single, vec![Value::String("b".into())]);
        assert!(query_json_path(input, "items").is_err());
    }

    #[test]
    fn toml_parses_sections_and_arrays() {
        let json = parse_toml("[server]\nport = 8080\nname = \"web\"\nlist = [1, 2]\n[db]\nurl = \"postgres://x\"");
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["server"]["port"], 8080);
        assert_eq!(value["server"]["name"], "web");
        assert_eq!(value["server"]["list"][1], 2);
        assert_eq!(value["db"]["url"], "postgres://x");
    }

    #[test]
    fn csv_json_roundtrip() {
        let json = csv_to_json("name,note\nAda,\"hi, there\"\nBob,x", ',').unwrap();
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value[0]["note"], "hi, there");
        let csv = json_to_csv(&json, ',').unwrap();
        assert!(csv.starts_with("name,note\n"));
        assert!(csv.contains("\"hi, there\""));
    }

    #[test]
    fn markdown_escapes_and_renders() {
        let html = markdown_to_html("# 标题\n- a\n- b\n\n**粗体** 和 `code`\n```\n<b>\n```");
        assert!(html.contains("<h1>标题</h1>"));
        assert!(html.contains("<ul>\n<li>a</li>\n<li>b</li>\n</ul>"));
        assert!(html.contains("<strong>粗体</strong>"));
        assert!(html.contains("<code>code</code>"));
        assert!(html.contains("&lt;b&gt;"));
    }

    #[test]
    fn sql_format_minify_extract() {
        let formatted = format_sql("select * from users where id=1");
        assert!(formatted.contains("SELECT"));
        assert!(formatted.contains('\n'));
        assert_eq!(
            minify_sql("select * -- comment\nfrom /* x */ users"),
            "select * from users"
        );
        assert_eq!(
            extract_sql_tables("select * from `users` join orders on 1=1 update logs"),
            vec!["users", "orders", "logs"]
        );
    }

    #[test]
    fn excel_table_detects_delimiter_and_converts() {
        let data = parse_table_data("a\tb\n1\t2", None);
        assert_eq!(data, vec![vec!["a", "b"], vec!["1", "2"]]);
        let value = table_to_json(&data, true, true, &[]);
        assert_eq!(value[0]["a"], "1");
        let typed = table_to_json(&data, true, true, &["number".to_string(), "boolean".to_string()]);
        assert_eq!(typed[0]["a"], 1);
        let rows = json_to_table(&typed);
        assert_eq!(rows[0], vec!["a", "b"]);
        assert_eq!(table_to_text_csv(&rows, ','), "a,b\n1,2");
    }

    #[test]
    fn excel_column_types_from_ui_are_applied() {
        assert_eq!(parse_column_types(""), Vec::<String>::new());
        assert_eq!(
            parse_column_types("number, boolean,unknown"),
            vec!["number".to_string(), "boolean".to_string(), "string".to_string()]
        );
        let (output, extra) = convert_excel(
            "name,age,active\nAda,36,yes\nBob,17,no",
            0,
            true,
            ",",
            "string,number,boolean",
        )
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value[0]["name"], "Ada");
        assert_eq!(value[0]["age"], 36);
        assert_eq!(value[0]["active"], true);
        assert_eq!(value[1]["age"], 17);
        assert_eq!(value[1]["active"], false);
        assert!(extra.contains("列类型：string,number,boolean"));

        // 数组模式同样应用列类型；无表头时按 col0/col1 命名
        let (output, _) = convert_excel("1,true\n2,false", 1, false, ",", "number,boolean").unwrap();
        let rows: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(rows, serde_json::json!([[1, true], [2, false]]));

        // JSON -> CSV 分支不受列类型影响
        let (csv, extra) = convert_excel("[{\"a\":1}]", 2, true, "", "number").unwrap();
        assert_eq!(csv, "a\n1");
        assert_eq!(extra, "共 2 行");
    }
}
