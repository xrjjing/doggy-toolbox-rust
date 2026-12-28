//! 工具台公共小工具：十六进制 / Base64 / URL 编解码、日期换算、JSON 输出与换行切分。
//!
//! 这里的语义与参考实现（`core-basic.ts`、`core-url-radix.ts`、`core-legacy.ts`）
//! 保持一致：编码大小写、非法输入的报错文案、`\r?\n` 换行切分等都与前端工具一致。

use serde::Serialize;

/// 字节转小写十六进制字符串。
pub fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 十六进制字符串转字节；允许空白，奇数长度或非十六进制字符报错。
pub fn hex_to_bytes(hex: &str) -> Result<Vec<u8>, String> {
    let normalized: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    if normalized.len() % 2 != 0 {
        return Err("非法 Hex：长度必须为偶数".to_string());
    }
    if !normalized.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("非法 Hex：包含非十六进制字符".to_string());
    }
    Ok(normalized
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).expect("ASCII 十六进制字符");
            u8::from_str_radix(text, 16).expect("已校验的十六进制")
        })
        .collect())
}

/// 规整 Base64 输入：去空白、校验字符集、补齐 padding。
pub fn normalize_base64(input: &str) -> Result<String, String> {
    let stripped: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if stripped.is_empty() {
        return Ok(String::new());
    }
    if !stripped
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
    {
        return Err("非法 Base64：包含不支持的字符".to_string());
    }
    match stripped.len() % 4 {
        1 => Err("非法 Base64：长度不合法".to_string()),
        2 => Ok(format!("{stripped}==")),
        3 => Ok(format!("{stripped}=")),
        _ => Ok(stripped),
    }
}

/// 标准 Base64 编码（带 padding）。
pub fn base64_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// 标准 Base64 解码为字节，兼容缺 padding 与空白。
pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let normalized = normalize_base64(text)?;
    if normalized.is_empty() {
        return Ok(Vec::new());
    }
    base64::engine::general_purpose::STANDARD
        .decode(normalized)
        .map_err(|error| format!("非法 Base64：{error}"))
}

/// Base64URL 编码（URL-safe 字母表，无 padding），用于 JWT。
pub fn base64url_encode(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Base64URL 解码为字节。
pub fn base64url_decode(text: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    let normalized = text.trim().replace('-', "+").replace('_', "/");
    let padded = normalize_base64(&normalized)?;
    base64::engine::general_purpose::STANDARD
        .decode(padded)
        .map_err(|error| format!("非法 Base64URL：{error}"))
}

/// 严格 UTF-8 解码，语义对应浏览器 `TextDecoder('utf-8', { fatal: true })`。
pub fn utf8_decode_strict(bytes: &[u8]) -> Result<String, String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| "字节序列不是合法的 UTF-8 文本".to_string())
}

/// 对应 JS `encodeURIComponent`：保留 `A-Za-z0-9-_.!~*'()`，其余按 UTF-8 百分号编码。
pub fn percent_encode_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text.as_bytes() {
        let ch = byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '!' | '~' | '*' | '\'' | '(' | ')')
        {
            out.push(ch);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// 对应 JS `decodeURIComponent`：`%XX` 还原为字节后按 UTF-8 严格解码，`+` 不转空格。
pub fn percent_decode_component(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return Err("非法 URL 编码：URI malformed".to_string());
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3])
                .ok()
                .and_then(|value| u8::from_str_radix(value, 16).ok())
                .ok_or_else(|| "非法 URL 编码：URI malformed".to_string())?;
            out.push(hex);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "非法 URL 编码：URI malformed".to_string())
}

/// POSIX shell 单参数转义，与参考实现 `shellQuote` 一致。
pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    let needs_quote = value
        .chars()
        .any(|c| c.is_whitespace() || "'\"$`\\!*?#&|()<>[]{};".contains(c));
    if !needs_quote {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// 两位补零。
pub fn pad2(value: i64) -> String {
    format!("{value:02}")
}

/// 三位补零。
pub fn pad3(value: i64) -> String {
    format!("{value:03}")
}

/// 按 `\r?\n` 切行，保持与前端 `split(/\r?\n/)` 相同结果。
pub fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect()
}

/// 把 JSON 值序列化为带自定义缩进的文本（`"  "` 或 `"\t"`）。
pub fn json_pretty(value: &serde_json::Value, indent: &str) -> String {
    let formatter = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let mut buffer = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut buffer, formatter);
    value.serialize(&mut serializer).expect("JSON 值总是可序列化");
    String::from_utf8(buffer).expect("JSON 文本始终是 UTF-8")
}

/// 当前 Unix 毫秒时间戳。
pub fn now_unix_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 公历日期 -> 自 1970-01-01 起的天数（不依赖时区）。
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// 自 1970-01-01 起的天数 -> (年, 月, 日)。
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip_and_errors() {
        assert_eq!(bytes_to_hex(&[0x00, 0x0f, 0xff]), "000fff");
        assert_eq!(hex_to_bytes("00 0f ff").unwrap(), vec![0x00, 0x0f, 0xff]);
        assert!(hex_to_bytes("abc").is_err());
        assert!(hex_to_bytes("zz").is_err());
    }

    #[test]
    fn base64_tolerates_missing_padding() {
        assert_eq!(base64_encode("你好".as_bytes()), "5L2g5aW9");
        assert_eq!(normalize_base64("5L2g5aW9").unwrap(), "5L2g5aW9");
        assert_eq!(base64_decode("5L2g5aW9").unwrap(), "你好".as_bytes());
        assert!(normalize_base64("a").is_err());
        assert!(normalize_base64("ab$d").is_err());
    }

    #[test]
    fn percent_component_matches_encodeuricomponent() {
        assert_eq!(percent_encode_component("https://a.b/c d?x=中"), "https%3A%2F%2Fa.b%2Fc%20d%3Fx%3D%E4%B8%AD");
        assert_eq!(percent_decode_component("a%20b").unwrap(), "a b");
        assert!(percent_decode_component("%E4").is_err());
    }

    #[test]
    fn civil_day_roundtrip() {
        let days = days_from_civil(2026, 4, 23);
        assert_eq!(civil_from_days(days), (2026, 4, 23));
        assert_eq!(civil_from_days(days + 10), (2026, 5, 3));
    }
}
