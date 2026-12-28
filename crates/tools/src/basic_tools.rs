//! 基础编码类工具：Base64、URL、UUID、命名风格、Base64/Hex、HTML 实体、Unicode、进制、
//! 键值对互转。算法语义对齐参考实现 `core-basic.ts`、`core-url-radix.ts`、`core-unicode.ts`、
//! `core-legacy.ts`。

use cpui::Ui;
use rand::RngCore;

use crate::ui_kit::{self, Snapshot, TextState};
use crate::util::{
    base64_decode, base64_encode, bytes_to_hex, hex_to_bytes, percent_decode_component,
    percent_encode_component, split_lines, utf8_decode_strict,
};

#[derive(Default)]
pub struct State {
    /// choice: 0 编码，1 解码。
    pub base64: TextState,
    /// choice: 0 单条编解码，1 批量编码，2 批量解码。
    pub url: TextState,
    pub uuid: TextState,
    pub naming: TextState,
    pub b64hex: TextState,
    /// choice: 0 十进制编码，1 十六进制编码，2 解码。
    pub html_entity: TextState,
    /// choice: 0 \u 转义，1 \u 反转义，2 \x 转义，3 \x 反转义，4 自动识别解码。
    pub unicode: TextState,
    /// choice: 0 自动识别，1 二进制，2 八进制，3 十进制，4 十六进制。
    pub radix: TextState,
    /// choice: 0 JSON 对象 -> key=value，1 key=value -> JSON 对象。
    pub data_convert: TextState,
}

// ===================== Base64 =====================

pub fn base64_encode_text(text: &str) -> String {
    base64_encode(text.as_bytes())
}

pub fn base64_decode_text_strict(text: &str) -> Result<String, String> {
    utf8_decode_strict(&base64_decode(text)?)
}

// ===================== URL =====================

/// 批量编码：空行保持空行。
pub fn url_encode_batch(text: &str) -> String {
    split_lines(text)
        .into_iter()
        .map(|line| if line.is_empty() { String::new() } else { percent_encode_component(line) })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 批量解码：失败行保留原文并记录行号错误。
pub fn url_decode_batch(text: &str) -> (String, Vec<String>) {
    let mut result = Vec::new();
    let mut errors = Vec::new();
    for (index, line) in split_lines(text).into_iter().enumerate() {
        if line.is_empty() {
            result.push(String::new());
            continue;
        }
        match percent_decode_component(line) {
            Ok(decoded) => result.push(decoded),
            Err(error) => {
                result.push(line.to_string());
                errors.push(format!("第 {} 行：{}", index + 1, error));
            }
        }
    }
    (result.join("\n"), errors)
}

/// 判断文本是否像 URL 编码内容，以及置信度（0~1）。
pub fn detect_url_encoded(text: &str) -> (bool, f64) {
    let value = text.trim();
    if value.is_empty() {
        return (false, 0.0);
    }
    let percent_triplets = value
        .as_bytes()
        .windows(3)
        .filter(|window| {
            window[0] == b'%'
                && window[1].is_ascii_hexdigit()
                && window[2].is_ascii_hexdigit()
        })
        .count();
    if percent_triplets == 0 {
        return (false, 0.0);
    }
    let ratio = (percent_triplets as f64 * 3.0) / value.chars().count() as f64;
    match percent_decode_component(value) {
        Ok(decoded) if decoded != value => {
            let confidence = if ratio > 0.3 {
                0.95
            } else if ratio > 0.1 {
                0.8
            } else {
                0.6
            };
            (true, confidence)
        }
        Ok(_) => (false, 0.2),
        Err(_) => (false, 0.3),
    }
}

// ===================== UUID =====================

/// 生成一个 UUID v4。
pub fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = bytes_to_hex(&bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

// ===================== 命名风格 =====================

fn split_identifier_words(part: &str) -> Vec<String> {
    let chars: Vec<char> = part.chars().collect();
    let len = chars.len();
    let mut words = Vec::new();
    let mut index = 0;
    while index < len {
        let current = chars[index];
        if current.is_ascii_uppercase() {
            let mut end = index;
            while end < len && chars[end].is_ascii_uppercase() {
                end += 1;
            }
            let at_end_or_digit = end == len || chars[end].is_ascii_digit();
            if at_end_or_digit {
                words.push(chars[index..end].iter().collect());
                index = end;
                continue;
            }
            // 连续大写后面跟小写：最后一个大写属于下一个单词
            if chars[end].is_ascii_lowercase() && end - index >= 2 {
                words.push(chars[index..end - 1].iter().collect());
                index = end - 1;
                continue;
            }
        }
        if current.is_ascii_alphabetic() {
            let start = index;
            let mut end = index;
            if chars[end].is_ascii_uppercase() {
                end += 1;
            }
            if end < len && chars[end].is_ascii_lowercase() {
                while end < len && chars[end].is_ascii_lowercase() {
                    end += 1;
                }
                words.push(chars[start..end].iter().collect());
                index = end;
                continue;
            }
        } else if current.is_ascii_digit() {
            let start = index;
            let mut end = index;
            while end < len && chars[end].is_ascii_digit() {
                end += 1;
            }
            words.push(chars[start..end].iter().collect());
            index = end;
            continue;
        }
        index += 1;
    }
    words
}

fn split_words(input: &str) -> Vec<String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Vec::new();
    }
    let normalized: String = raw
        .chars()
        .map(|c| if c == '_' || c == '-' { ' ' } else { c })
        .collect();
    let mut words = Vec::new();
    for part in normalized.split_whitespace() {
        words.extend(split_identifier_words(part));
    }
    words
}

fn is_acronym(word: &str) -> bool {
    word.chars().count() > 1
        && word.to_uppercase() == word
        && word.to_lowercase() != word.to_uppercase()
}

fn titleize(word: &str) -> String {
    if word.is_empty() {
        return String::new();
    }
    if is_acronym(word) {
        return word.to_string();
    }
    let lower = word.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// 输出全部命名风格，顺序与参考实现一致。
pub fn to_naming_formats(input: &str) -> Vec<(&'static str, String)> {
    let words = split_words(input);
    if words.is_empty() {
        return vec![
            ("space", String::new()),
            ("camelSpace", String::new()),
            ("kebab", String::new()),
            ("snakeUpper", String::new()),
            ("pascal", String::new()),
            ("camel", String::new()),
            ("snake", String::new()),
        ];
    }
    let lower: Vec<String> = words.iter().map(|word| word.to_lowercase()).collect();
    let upper: Vec<String> = words.iter().map(|word| word.to_uppercase()).collect();
    let titled: Vec<String> = words.iter().map(|word| titleize(word)).collect();
    let camel = format!("{}{}", lower[0], titled[1..].join(""));
    vec![
        ("space", lower.join(" ")),
        ("camelSpace", titled.join(" ")),
        ("kebab", lower.join("-")),
        ("snakeUpper", upper.join("_")),
        ("pascal", titled.join("")),
        ("camel", camel),
        ("snake", lower.join("_")),
    ]
}

// ===================== Base64 / Hex =====================

/// 识别输入更像 Hex 还是 Base64，并返回另一种表示与 UTF-8 文本。
pub fn convert_base64_hex(input: &str) -> Result<Vec<(String, String)>, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("请输入 Base64 或 Hex 内容".to_string());
    }
    let compact: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    let looks_hex = compact.chars().all(|c| c.is_ascii_hexdigit()) && compact.len() % 2 == 0;
    if looks_hex {
        let bytes = hex_to_bytes(&compact)?;
        let text = String::from_utf8_lossy(&bytes).to_string();
        let base64 = base64_encode_text(&text);
        Ok(vec![
            ("识别结果".to_string(), "hex".to_string()),
            ("UTF-8 文本".to_string(), text),
            ("Base64".to_string(), base64),
        ])
    } else {
        let bytes = base64_decode(raw)?;
        let text = utf8_decode_strict(&bytes)?;
        let hex = bytes_to_hex(&bytes);
        Ok(vec![
            ("识别结果".to_string(), "base64".to_string()),
            ("UTF-8 文本".to_string(), text),
            ("Hex".to_string(), hex),
        ])
    }
}

// ===================== HTML 实体 =====================

/// 编码为 HTML 实体；`use_hex` 决定 `&#x..;` 还是 `&#..;`。
pub fn html_entity_encode(text: &str, use_hex: bool) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let code = ch as u32;
        if use_hex {
            out.push_str(&format!("&#x{code:X};"));
        } else {
            out.push_str(&format!("&#{code};"));
        }
    }
    out
}

/// 解码 `&#x..;` 与 `&#..;` 实体。
pub fn html_entity_decode(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '&' && chars.get(index + 1) == Some(&'#') {
            let hex_mode = matches!(chars.get(index + 2), Some('x') | Some('X'));
            let digits_start = index + if hex_mode { 3 } else { 2 };
            let mut end = digits_start;
            while end < chars.len()
                && (if hex_mode { chars[end].is_ascii_hexdigit() } else { chars[end].is_ascii_digit() })
            {
                end += 1;
            }
            if end > digits_start && chars.get(end) == Some(&';') {
                let digits: String = chars[digits_start..end].iter().collect();
                let radix = if hex_mode { 16 } else { 10 };
                let code = u32::from_str_radix(&digits, radix).unwrap_or(u32::MAX);
                out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                index = end + 1;
                continue;
            }
        }
        out.push(chars[index]);
        index += 1;
    }
    out
}

// ===================== Unicode 转义 =====================

/// 把每个字符转成 `\uXXXX`；超过 BMP 的字符拆成 UTF-16 代理对。
pub fn unicode_escape(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        let code = ch as u32;
        if code > 0xFFFF {
            let adjusted = code - 0x1_0000;
            let high = adjusted / 0x400 + 0xD800;
            let low = adjusted % 0x400 + 0xDC00;
            out.push_str(&format!("\\u{high:04X}\\u{low:04X}"));
        } else {
            out.push_str(&format!("\\u{code:04X}"));
        }
    }
    out
}

/// 把 `\uXXXX` 还原为字符，按 UTF-16 code unit 拼接。
pub fn unicode_unescape(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut units: Vec<u16> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\\'
            && chars.get(index + 1) == Some(&'u')
            && index + 6 <= chars.len()
            && chars[index + 2..index + 6].iter().all(|c| c.is_ascii_hexdigit())
        {
            let hex: String = chars[index + 2..index + 6].iter().collect();
            let unit = u16::from_str_radix(&hex, 16).unwrap_or(0);
            units.push(unit);
            index += 6;
            continue;
        }
        let mut buffer = [0u16; 2];
        for unit in chars[index].encode_utf16(&mut buffer) {
            units.push(*unit);
        }
        index += 1;
    }
    String::from_utf16_lossy(&units)
}

/// 每个 UTF-8 字节转成 `\xXX`。
pub fn hex_escape(text: &str) -> String {
    text.as_bytes()
        .iter()
        .map(|byte| format!("\\x{byte:02X}"))
        .collect()
}

/// 把 `\xXX` 还原为字节后按 UTF-8 宽松解码。
pub fn hex_unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && bytes.get(index + 1) == Some(&b'x')
            && index + 3 < bytes.len()
            && let Ok(pair) = std::str::from_utf8(&bytes[index + 2..index + 4])
            && let Ok(byte) = u8::from_str_radix(pair, 16)
        {
            out.push(byte);
            index += 4;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 识别转义格式：`unicode` / `hex` / `html_hex` / `html_dec` / `plain` / `unknown`。
pub fn detect_escape_format(text: &str) -> &'static str {
    let value = text.trim();
    if value.is_empty() {
        return "unknown";
    }
    if has_escape_marker(value, "\\u", 4, true) {
        return "unicode";
    }
    if has_escape_marker(value, "\\x", 2, true) {
        return "hex";
    }
    if value.contains("&#x") && value.contains(';') {
        return "html_hex";
    }
    if value.contains("&#") && value.contains(';') {
        return "html_dec";
    }
    "plain"
}

fn has_escape_marker(value: &str, marker: &str, digits: usize, hex: bool) -> bool {
    let bytes = value.as_bytes();
    let marker = marker.as_bytes();
    for start in 0..bytes.len() {
        if bytes[start..].starts_with(marker) && start + marker.len() + digits <= bytes.len() {
            let tail = &bytes[start + marker.len()..start + marker.len() + digits];
            let ok = if hex {
                tail.iter().all(|byte| byte.is_ascii_hexdigit())
            } else {
                tail.iter().all(|byte| byte.is_ascii_digit())
            };
            if ok {
                return true;
            }
        }
    }
    false
}

/// 自动识别格式并解码，返回 (结果, 格式中文名)。
pub fn smart_decode(text: &str) -> (String, &'static str) {
    match detect_escape_format(text) {
        "unicode" => (unicode_unescape(text), "Unicode (\\uXXXX)"),
        "hex" => (hex_unescape(text), "Hex (\\xXX)"),
        "html_hex" | "html_dec" => (html_entity_decode(text), "HTML Entity"),
        _ => (text.to_string(), "纯文本"),
    }
}

/// 同时输出四种编码结果，对齐参考实现 `encodeAll`。
pub fn encode_all(text: &str) -> Vec<(&'static str, String)> {
    vec![
        ("Unicode", unicode_escape(text)),
        ("Hex", hex_escape(text)),
        ("HTML 十六进制", html_entity_encode(text, true)),
        ("HTML 十进制", html_entity_encode(text, false)),
    ]
}

// ===================== 进制转换 =====================

/// 大整数（仅支持非负），用于 2/8/10/16 进制互转。
#[derive(Clone)]
struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// 多字节序乘加：value = value * radix + digit
    fn mul_add(&mut self, radix: u32, digit: u32) {
        let mut carry = digit as u64;
        for limb in self.limbs.iter_mut() {
            let product = *limb as u64 * radix as u64 + carry;
            *limb = product as u32;
            carry = product >> 32;
        }
        if carry > 0 {
            self.limbs.push(carry as u32);
        }
    }

    /// 除以小数 radix，返回余数。
    fn div_mod_small(&mut self, radix: u32) -> u32 {
        let mut rem: u64 = 0;
        for limb in self.limbs.iter_mut().rev() {
            let current = (rem << 32) | *limb as u64;
            *limb = (current / radix as u64) as u32;
            rem = current % radix as u64;
        }
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        rem as u32
    }

    fn to_radix(&mut self, radix: u32, upper: bool) -> String {
        if self.is_zero() {
            return "0".to_string();
        }
        let digits = b"0123456789abcdef";
        let mut out = Vec::new();
        while !self.is_zero() {
            let rem = self.div_mod_small(radix) as usize;
            out.push(digits[rem] as char);
        }
        out.reverse();
        let text: String = out.into_iter().collect();
        if upper { text.to_uppercase() } else { text }
    }
}

/// 自动识别进制，返回 (进制, 数字部分) 。
pub fn detect_radix(text: &str) -> Option<(u32, String)> {
    let value = text.trim().to_lowercase();
    if value.is_empty() {
        return None;
    }
    let body = value.strip_prefix('-').unwrap_or(&value);
    if body.is_empty() {
        return None;
    }
    for (prefix, radix, check) in [
        ("0b", 2u32, (|s: &str| s.chars().all(|c| c == '0' || c == '1')) as fn(&str) -> bool),
        ("0o", 8u32, |s: &str| s.chars().all(|c| ('0'..='7').contains(&c))),
        ("0x", 16u32, |s: &str| s.chars().all(|c| c.is_ascii_hexdigit())),
    ] {
        if let Some(rest) = body.strip_prefix(prefix)
            && !rest.is_empty()
            && check(rest)
        {
            return Some((radix, rest.to_string()));
        }
    }
    if body.chars().all(|c| c.is_ascii_digit()) {
        return Some((10, body.to_string()));
    }
    if body.chars().all(|c| c == '0' || c == '1') {
        return Some((2, body.to_string()));
    }
    if body.chars().all(|c| ('0'..='7').contains(&c)) {
        return Some((8, body.to_string()));
    }
    if body.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some((16, body.to_string()));
    }
    None
}

/// 把输入按 `from_radix`（None 表示自动识别）解析成十进制大整数。
fn parse_big_uint(text: &str, from_radix: Option<u32>) -> Result<(bool, BigUint, u32), String> {
    let raw = text.trim();
    if raw.is_empty() {
        return Err("输入为空或无法解析".to_string());
    }
    let negative = raw.starts_with('-');
    let body = raw.strip_prefix('-').unwrap_or(raw).to_lowercase();
    let (detected_radix, detected_digits) =
        detect_radix(raw).ok_or_else(|| "无法识别输入进制".to_string())?;
    let radix = from_radix.unwrap_or(detected_radix);
    let digits = match radix {
        r if r == detected_radix => detected_digits,
        _ => {
            let stripped = body
                .strip_prefix("0b")
                .or_else(|| body.strip_prefix("0o"))
                .or_else(|| body.strip_prefix("0x"))
                .unwrap_or(&body);
            stripped.to_string()
        }
    };
    if digits.is_empty() {
        return Err("输入为空或无法解析".to_string());
    }
    let mut value = BigUint::zero();
    for ch in digits.chars() {
        let digit = ch
            .to_digit(radix)
            .ok_or_else(|| format!("输入包含不符合 {radix} 进制的字符：{ch}"))?;
        value.mul_add(radix, digit);
    }
    Ok((negative, value, radix))
}

/// 输出全部进制表示，顺序固定：二进制 / 八进制 / 十进制 / 十六进制（大写）。
pub fn convert_to_all_radix(
    text: &str,
    from_radix: Option<u32>,
) -> Result<(u32, Vec<(&'static str, String)>), String> {
    let (negative, mut value, radix) = parse_big_uint(text, from_radix)?;
    let sign = if negative && !value.is_zero() { "-" } else { "" };
    let bin = format!("{sign}{}", value.clone().to_radix(2, false));
    let oct = format!("{sign}{}", value.clone().to_radix(8, false));
    let dec = format!("{sign}{}", value.clone().to_radix(10, false));
    let hex = format!("{sign}{}", value.to_radix(16, true));
    Ok((
        radix,
        vec![("二进制", bin), ("八进制", oct), ("十进制", dec), ("十六进制", hex)],
    ))
}

// ===================== 键值对互转 =====================

fn json_scalar_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// JSON 对象转 `key=value` 行；复杂值序列化为 JSON。
pub fn to_key_value_lines(input: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(input).map_err(|error| format!("JSON 解析失败：{error}"))?;
    let object = value.as_object().ok_or_else(|| "请输入 JSON 对象".to_string())?;
    Ok(object
        .iter()
        .map(|(key, val)| format!("{key}={}", json_scalar_text(val)))
        .collect::<Vec<_>>()
        .join("\n"))
}

/// `key=value` 行解析为 JSON 对象，缺少等号的行视为空值。
pub fn parse_key_value_lines(input: &str) -> String {
    let mut object = serde_json::Map::new();
    for line in split_lines(input) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (key, value) = match trimmed.find('=') {
            Some(index) => (trimmed[..index].trim(), trimmed[index + 1..].trim()),
            None => (trimmed, ""),
        };
        object.insert(
            key.to_string(),
            serde_json::Value::String(value.to_string()),
        );
    }
    crate::util::json_pretty(&serde_json::Value::Object(object), "  ")
}

// ===================== 界面 =====================

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "base64" => ui_base64(ui, state),
        "url" => ui_url(ui, state),
        "uuid" => ui_uuid(ui, state),
        "naming" => ui_naming(ui, state),
        "b64hex" => ui_b64hex(ui, state),
        "html-entity" => ui_html_entity(ui, state),
        "unicode" => ui_unicode(ui, state),
        "radix" => ui_radix(ui, state),
        "data-convert" => ui_data_convert(ui, state),
        _ => {}
    }
}

/// 导出指定工具的输入输出快照，供复核草稿使用。
pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "base64" => state.base64.snapshot(),
        "url" => state.url.snapshot(),
        "uuid" => state.uuid.snapshot(),
        "naming" => state.naming.snapshot(),
        "b64hex" => state.b64hex.snapshot(),
        "html-entity" => state.html_entity.snapshot(),
        "unicode" => state.unicode.snapshot(),
        "radix" => state.radix.snapshot(),
        "data-convert" => state.data_convert.snapshot(),
        _ => Snapshot::default(),
    }
}

fn ui_base64(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.base64;
    ui_kit::page(ui, "Base64", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut st.choice, &[(0usize, "编码"), (1, "解码")]);
            if ui.button("转换").primary().clicked() {
                let result = if st.choice == 0 {
                    Ok((base64_encode_text(&st.input), format!("输入 {} 字节", st.input.len())))
                } else {
                    base64_decode_text_strict(&st.input)
                        .map(|text| (text.clone(), format!("解码 {} 字节", text.len())))
                };
                match result {
                    Ok((output, extra)) => st.done(output, extra),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "输入要编码或解码的文本", 5);
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_url(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.url;
    ui_kit::page(ui, "URL 编解码", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "单条编解码"), (1, "批量编码"), (2, "批量解码")],
            );
            ui.checkbox(&mut st.flag, "反向（单条模式下为解码）");
            if ui.button("执行").primary().clicked() {
                let result = match st.choice {
                    0 => {
                        if st.flag {
                            percent_decode_component(st.input.trim())
                                .map(|text| (text, String::new()))
                        } else {
                            Ok((percent_encode_component(&st.input), String::new()))
                        }
                    }
                    1 => Ok((url_encode_batch(&st.input), String::new())),
                    _ => {
                        let (output, errors) = url_decode_batch(&st.input);
                        if errors.is_empty() {
                            Ok((output, "全部行解码成功".to_string()))
                        } else {
                            Err(errors.join("\n"))
                        }
                    }
                };
                match result {
                    Ok((output, extra)) => st.done(output, extra),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
            let (detected, confidence) = detect_url_encoded(&st.input);
            ui.badge(if detected {
                format!("疑似 URL 编码 {:.0}%", confidence * 100.0)
            } else {
                "非 URL 编码".to_string()
            });
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "输入 URL 或文本，批量模式每行一条", 5);
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_uuid(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.uuid;
    ui_kit::page(ui, "UUID", |ui| {
        if st.param.is_empty() {
            st.param = "1".to_string();
        }
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.text("数量").text_sm().muted();
            ui.text_input(&mut st.param).w(80).placeholder("1");
            if ui.button("生成 v4").primary().clicked() {
                let count = st.param.trim().parse::<usize>().unwrap_or(1).clamp(1, 1000);
                let values: Vec<String> = (0..count).map(|_| uuid_v4()).collect();
                st.done(values.join("\n"), format!("已生成 {count} 个 UUID v4"));
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_naming(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.naming;
    ui_kit::page(ui, "命名风格转换", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            if ui.button("转换").primary().clicked() {
                let formats = to_naming_formats(&st.input);
                let output = formats
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入标识符", &mut st.input, "例如 user_profile_name 或 httpServer", 3);
        ui_kit::output_block(ui, "全部风格", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_b64hex(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.b64hex;
    ui_kit::page(ui, "Base64 / Hex 互转", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("识别并转换").primary().clicked() {
                match convert_base64_hex(&st.input) {
                    Ok(pairs) => {
                        let output = pairs
                            .iter()
                            .map(|(name, value)| format!("{name}: {value}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        st.done(output, "");
                    }
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "粘贴 Base64 或 Hex 文本", 4);
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_html_entity(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.html_entity;
    ui_kit::page(ui, "HTML 实体", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "十进制编码"), (1, "十六进制编码"), (2, "解码")],
            );
            if ui.button("执行").primary().clicked() {
                let output = match st.choice {
                    0 => html_entity_encode(&st.input, false),
                    1 => html_entity_encode(&st.input, true),
                    _ => html_entity_decode(&st.input),
                };
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "输入文本或 HTML 实体", 4);
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_unicode(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.unicode;
    ui_kit::page(ui, "Unicode 转义", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "\\uXXXX 转义"),
                    (1, "\\uXXXX 反转义"),
                    (2, "\\xXX 转义"),
                    (3, "\\xXX 反转义"),
                    (4, "自动识别解码"),
                ],
            );
            if ui.button("执行").primary().clicked() {
                let (output, extra) = match st.choice {
                    0 => (unicode_escape(&st.input), String::new()),
                    1 => (unicode_unescape(&st.input), String::new()),
                    2 => (hex_escape(&st.input), String::new()),
                    3 => (hex_unescape(&st.input), String::new()),
                    _ => {
                        let (result, format) = smart_decode(&st.input);
                        (result, format!("识别为 {format}"))
                    }
                };
                st.done(output, extra);
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
            if ui.button("查看全部编码").outline().clicked() {
                let output = encode_all(&st.input)
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                st.done(output, "");
            }
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "输入文本或转义序列", 4);
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_radix(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.radix;
    ui_kit::page(ui, "进制转换", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "自动识别"),
                    (1, "源进制 2"),
                    (2, "源进制 8"),
                    (3, "源进制 10"),
                    (4, "源进制 16"),
                ],
            );
            if ui.button("转换").primary().clicked() {
                let from = match st.choice {
                    1 => Some(2),
                    2 => Some(8),
                    3 => Some(10),
                    4 => Some(16),
                    _ => None,
                };
                match convert_to_all_radix(&st.input, from) {
                    Ok((detected, rows)) => {
                        let output = rows
                            .iter()
                            .map(|(name, value)| format!("{name}: {value}"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        st.done(output, format!("识别进制：{detected}"));
                    }
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "支持 0b / 0o / 0x 前缀或十进制整数", 3);
        ui_kit::output_block(ui, "全部进制", &mut st.output, 5);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_data_convert(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.data_convert;
    ui_kit::page(ui, "JSON 与 key=value 互转", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[(0usize, "JSON 对象 -> key=value"), (1, "key=value -> JSON 对象")],
            );
            if ui.button("转换").primary().clicked() {
                let result = if st.choice == 0 {
                    to_key_value_lines(&st.input)
                } else {
                    Ok(parse_key_value_lines(&st.input))
                };
                match result {
                    Ok(output) => st.done(output, ""),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "JSON 对象或每行一个 key=value", 5);
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_text_roundtrip() {
        assert_eq!(base64_encode_text("hello"), "aGVsbG8=");
        assert_eq!(base64_decode_text_strict("aGVsbG8=").unwrap(), "hello");
        assert!(base64_decode_text_strict("///").is_err());
    }

    #[test]
    fn url_batch_reports_line_errors() {
        assert_eq!(url_encode_batch("a b\n\n中文"), "a%20b\n\n%E4%B8%AD%E6%96%87");
        let (output, errors) = url_decode_batch("a%20b\n%E4");
        assert_eq!(output, "a b\n%E4");
        assert_eq!(errors.len(), 1);
        assert!(errors[0].starts_with("第 2 行："));
    }

    #[test]
    fn detect_url_encoded_ratio() {
        let (detected, confidence) = detect_url_encoded("%E4%B8%AD%E6%96%87");
        assert!(detected);
        assert!((confidence - 0.95).abs() < 1e-6);
        assert_eq!(detect_url_encoded("plain"), (false, 0.0));
    }

    #[test]
    fn uuid_v4_shape() {
        let value = uuid_v4();
        assert_eq!(value.len(), 36);
        assert_eq!(&value[14..15], "4");
        assert!(matches!(&value[19..20], "8" | "9" | "a" | "b"));
    }

    #[test]
    fn naming_formats_match_reference() {
        let formats = to_naming_formats("user_profile_name");
        let get = |name: &str| {
            formats
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
                .unwrap()
        };
        assert_eq!(get("pascal"), "UserProfileName");
        assert_eq!(get("camel"), "userProfileName");
        assert_eq!(get("snakeUpper"), "USER_PROFILE_NAME");
        assert_eq!(get("kebab"), "user-profile-name");
        assert_eq!(get("camelSpace"), "User Profile Name");
    }

    #[test]
    fn naming_keeps_acronyms() {
        let formats = to_naming_formats("httpServerURL");
        let pascal = formats.iter().find(|(key, _)| *key == "pascal").unwrap().1.clone();
        assert_eq!(pascal, "HttpServerURL");
    }

    #[test]
    fn b64hex_autodetect() {
        let from_hex = convert_base64_hex("68656c6c6f").unwrap();
        assert_eq!(from_hex[0].1, "hex");
        assert_eq!(from_hex[2].1, "aGVsbG8=");
        let from_b64 = convert_base64_hex("aGVsbG8=").unwrap();
        assert_eq!(from_b64[0].1, "base64");
        assert_eq!(from_b64[2].1, "68656c6c6f");
    }

    #[test]
    fn html_entity_roundtrip() {
        assert_eq!(html_entity_encode("A中", true), "&#x41;&#x4E2D;");
        assert_eq!(html_entity_encode("A", false), "&#65;");
        assert_eq!(html_entity_decode("&#x41;&#20013;"), "A中");
    }

    #[test]
    fn unicode_escape_handles_supplementary() {
        assert_eq!(unicode_escape("A你"), "\\u0041\\u4F60");
        assert_eq!(unicode_unescape("\\u0041\\u4F60"), "A你");
        let escaped = unicode_escape("😀");
        assert_eq!(escaped, "\\uD83D\\uDE00");
        assert_eq!(unicode_unescape(&escaped), "😀");
    }

    #[test]
    fn hex_escape_roundtrip() {
        assert_eq!(hex_escape("A你"), "\\x41\\xE4\\xBD\\xA0");
        assert_eq!(hex_unescape("\\x41\\xE4\\xBD\\xA0"), "A你");
    }

    #[test]
    fn radix_conversion_handles_big_values() {
        let (detected, rows) = convert_to_all_radix("0xFF", None).unwrap();
        assert_eq!(detected, 16);
        assert_eq!(rows[2].1, "255");
        let (_, big) = convert_to_all_radix("123456789012345678901234567890", Some(10)).unwrap();
        assert_eq!(big[0].1, "1100011101110100100001111111101101100001101110011111000001110111001001110001111110000101011010010");
        let (_, negative) = convert_to_all_radix("-255", None).unwrap();
        assert_eq!(negative[2].1, "-255");
    }

    #[test]
    fn key_value_roundtrip() {
        assert_eq!(
            to_key_value_lines("{\"a\":1,\"b\":\"x\",\"c\":true}").unwrap(),
            "a=1\nb=x\nc=true"
        );
        let parsed = parse_key_value_lines("a=1\nb = x\nnoeq");
        assert!(parsed.contains("\"a\": \"1\""));
        assert!(parsed.contains("\"b\": \"x\""));
        assert!(parsed.contains("\"noeq\": \"\""));
    }
}
