//! 通用工具：时间戳、ID、文本清洗、宽松 JSON 反序列化与 Base64。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use serde_json::Value;

use std::collections::HashSet;

/// 命令默认分组 ID，与 Web 版 `CommandService` 的 `DEFAULT_TAB_ID` 保持一致。
pub const DEFAULT_TAB_ID: &str = "default";
/// HTTP 默认集合 ID，与 Web 版 `HttpCollectionService` 的 `DEFAULT_COLLECTION_ID` 保持一致。
pub const DEFAULT_COLLECTION_ID: &str = "default";

/// 当前 UTC 时间，格式与 Web 版 `Date.toISOString()` 对齐（秒级、带 Z）。
pub fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    iso_from_unix(secs)
}

/// 把 Unix 秒转换为 `YYYY-MM-DDTHH:MM:SSZ`。
pub fn iso_from_unix(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant 的 civil-from-days 算法，避免为时间格式化引入额外依赖。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (if month <= 2 { year + 1 } else { year }, month as u32, day as u32)
}

/// 生成带前缀的唯一 ID（格式不追求 UUID，只要求在单进程内唯一且可读）。
pub fn new_id(prefix: &str) -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{nanos:x}-{seq:x}")
}

/// 去除 `\r` 并裁掉首尾空白，等价 Web 版 `sanitizeText`。
pub fn sanitize_text(value: &str) -> String {
    value.replace('\r', "").trim().to_string()
}

/// 去除 `\r` 但保留首尾空白，用于 HTTP body 这类原样文本。
pub fn sanitize_body(value: &str) -> String {
    value.replace('\r', "")
}

/// 按行拆分为去空行列表（等价 `sanitizeLines`）。
pub fn sanitize_lines_from_text(value: &str) -> Vec<String> {
    value
        .split('\n')
        .map(|line| sanitize_text(line))
        .filter(|line| !line.is_empty())
        .collect()
}

/// 清洗并去重标签，保持首次出现的顺序。
pub fn sanitize_tags(tags: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for tag in tags {
        let clean = sanitize_text(tag);
        if !clean.is_empty() && seen.insert(clean.clone()) {
            out.push(clean);
        }
    }
    out
}

/// UI 里用逗号/顿号分隔的标签文本转为数组。
pub fn parse_tags_text(text: &str) -> Vec<String> {
    let parts: Vec<String> = text
        .split([',', '，', '、'])
        .map(|part| sanitize_text(part))
        .filter(|part| !part.is_empty())
        .collect();
    sanitize_tags(&parts)
}

/// 标签数组转 UI 文本。
pub fn tags_to_text(tags: &[String]) -> String {
    tags.join(", ")
}

/// 标准 Base64 编码（RFC 4648，带 `=` 填充），用于 Basic 认证头。
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// 宽松字符串反序列化：`null`/数字/bool 都转成字符串，避免旧数据单个字段类型漂移导致整份文档加载失败。
pub fn de_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(value_to_string).unwrap_or_default())
}

/// 宽松字符串数组：兼容 `null`、JSON 字符串包裹的数组以及混合类型元素。
pub fn de_string_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) => serde_json::from_str::<Vec<Value>>(&text)
            .map(|items| {
                items
                    .iter()
                    .filter_map(value_to_string)
                    .filter(|item| !item.trim().is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(value_to_string)
            .filter(|item| !item.trim().is_empty())
            .collect(),
        _ => Vec::new(),
    })
}

/// 宽松布尔反序列化：兼容 `0/1` 与 `"true"/"false"`。
pub fn de_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Bool(flag)) => flag,
        Some(Value::Number(number)) => number.as_i64().unwrap_or(0) != 0,
        Some(Value::String(text)) => matches!(text.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
        _ => false,
    })
}

/// 宽松整数反序列化：数字或数字字符串，非法值回退 `fallback`。
pub fn de_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|f| f.round() as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse::<f64>().map(|f| f.round() as i64).unwrap_or(0),
        _ => 0,
    })
}

/// 宽松 u64：负数按 0 处理。
pub fn de_u64<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(de_i64(deserializer)?.max(0) as u64)
}

/// 解析 JSON 文本，统一错误文案。
pub fn parse_json(text: &str, label: &str) -> Result<Value, String> {
    serde_json::from_str::<Value>(text).map_err(|error| format!("{label} JSON 解析失败：{error}"))
}

/// 由外部 JSON 值直接转字符串（旧备份字段清洗用）。
pub fn json_text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(value_to_string)
        .map(|text| sanitize_text(&text))
        .unwrap_or_default()
}

/// 旧备份里的数组字段：数组或 JSON 字符串均可。
pub fn json_string_array(value: &Value, key: &str) -> Vec<String> {
    match value.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(value_to_string)
            .map(|text| sanitize_text(&text))
            .filter(|text| !text.is_empty())
            .collect(),
        Some(Value::String(text)) => serde_json::from_str::<Vec<Value>>(text)
            .map(|items| {
                items
                    .iter()
                    .filter_map(value_to_string)
                    .map(|text| sanitize_text(&text))
                    .filter(|text| !text.is_empty())
                    .collect()
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// JSON 数值字段（旧备份 order 等）。
pub fn json_i64(value: &Value, key: &str, fallback: i64) -> i64 {
    match value.get(key) {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|f| f.round() as i64))
            .unwrap_or(fallback),
        Some(Value::String(text)) => text.trim().parse::<f64>().map(|f| f.round() as i64).unwrap_or(fallback),
        _ => fallback,
    }
}

/// 拖拽重排：把 `source_id` 移到 `target_id` 原来的位置（先移除源项，再插入目标原索引，
/// 与 Web 视图 `splice` 后 `splice` 插入的规则一致）。
/// 源项与目标相同或任一 id 不在 `current` 中时返回 `None`，调用方据此判定为无效拖拽。
pub fn drag_reordered_ids(
    current: &[String],
    source_id: &str,
    target_id: &str,
) -> Option<Vec<String>> {
    if source_id == target_id {
        return None;
    }
    let source_index = current.iter().position(|id| id == source_id)?;
    let target_index = current.iter().position(|id| id == target_id)?;
    let mut reordered = current.to_vec();
    let source = reordered.remove(source_index);
    reordered.insert(target_index, source);
    Some(reordered)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn drag_reordered_ids_matches_web_splice_rules() {
        let current = ids(&["a", "b", "c", "d"]);
        // 向后拖：源项插到目标原索引，等价落在目标之后（Web 先移除再按目标原索引插入）。
        assert_eq!(
            drag_reordered_ids(&current, "a", "c").unwrap(),
            ids(&["b", "c", "a", "d"])
        );
        // 向前拖：落在目标之前。
        assert_eq!(
            drag_reordered_ids(&current, "d", "b").unwrap(),
            ids(&["a", "d", "b", "c"])
        );
        // 原地、未知 id 均视为无效拖拽。
        assert!(drag_reordered_ids(&current, "b", "b").is_none());
        assert!(drag_reordered_ids(&current, "x", "b").is_none());
        assert!(drag_reordered_ids(&current, "b", "x").is_none());
    }
}
