//! 文本与数据生成类工具：文本处理、文本排序、字符统计、数据脱敏、正则测试、颜色转换、
//! 随机密码、Mock 数据与文本对比。语义对齐参考实现 `core-text.ts`、`core-legacy.ts`、
//! `core-mock.ts`、`core-diff.ts`。

use cpui::Ui;
use rand::Rng;
use rand::RngCore;
use regex::Regex;
use serde_json::Value;

use crate::ui_kit::{self, Snapshot, TextState};
use crate::util::{
    civil_from_days, json_pretty, now_unix_millis, pad2, pad3, split_lines,
};

#[derive(Default)]
pub struct State {
    /// choice: 0 去重，1 反转行序，2 去空行，3 去首尾空格，4 加行号，5 去掉行号，6 标题化；
    /// flag: 大小写敏感；param: 起始行号。
    pub text: TextState,
    /// choice: 0 升序，1 降序，2 长度升序，3 长度降序，4 随机，5 反转，6 去空行，7 加行号，8 标题化；
    /// flag: 大小写敏感；param: 起始行号。
    pub text_sort: TextState,
    pub charcount: TextState,
    /// choice: 0 自动，1 手机号，2 邮箱，3 身份证，4 姓名，5 JSON；param: JSON 字段列表。
    pub mask: TextState,
    /// param: flags（g/i/m/s）；choice: 0 正则以 param 为准。
    pub regex: TextState,
    pub color: TextState,
    /// num: 密码长度（8~128）。
    pub password: TextState,
    pub mock: MockState,
    pub diff: DiffState,
}

#[derive(Default)]
pub struct MockState {
    /// choice: 0 姓名，1 邮箱，2 手机号，3 身份证，4 地址，5 UUID，6 日期。
    pub kind: usize,
    /// choice: 0 lines，1 json，2 csv，3 jsonlines。
    pub format: usize,
    pub count: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct DiffState {
    pub left: String,
    pub right: String,
    /// choice: 0 文本对比，1 JSON 对比。
    pub mode: usize,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
}

// ===================== 文本处理 =====================

/// 按行去重，保留首次出现顺序。
pub fn deduplicate(text: &str, case_sensitive: bool, trim_lines: bool) -> String {
    let mut seen: Vec<String> = Vec::new();
    let mut result: Vec<String> = Vec::new();
    for line in split_lines(text) {
        let normalized = if trim_lines { line.trim() } else { line };
        let key = if case_sensitive {
            normalized.to_string()
        } else {
            normalized.to_lowercase()
        };
        if !seen.contains(&key) {
            seen.push(key);
            result.push(normalized.to_string());
        }
    }
    result.join("\n")
}

/// 排序方式。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
    LengthAsc,
    LengthDesc,
    Random,
}

/// 行排序；`random` 时按随机打乱。
pub fn sort_lines(text: &str, order: SortOrder, case_sensitive: bool) -> String {
    let mut lines: Vec<String> = split_lines(text).into_iter().map(str::to_string).collect();
    if order == SortOrder::Random {
        // Fisher-Yates 洗牌，等价于参考实现的随机打乱语义
        let mut rng = rand::thread_rng();
        for index in (1..lines.len()).rev() {
            let target = rng.gen_range(0..=index);
            lines.swap(index, target);
        }
        return lines.join("\n");
    }
    lines.sort_by(|left, right| match order {
        SortOrder::LengthAsc => left.chars().count().cmp(&right.chars().count()),
        SortOrder::LengthDesc => right.chars().count().cmp(&left.chars().count()),
        _ => {
            let a = if case_sensitive { left.clone() } else { left.to_lowercase() };
            let b = if case_sensitive { right.clone() } else { right.to_lowercase() };
            if order == SortOrder::Desc { b.cmp(&a) } else { a.cmp(&b) }
        }
    });
    lines.join("\n")
}

/// 反转行顺序。
pub fn reverse_lines(text: &str) -> String {
    let mut lines: Vec<&str> = split_lines(text);
    lines.reverse();
    lines.join("\n")
}

/// 去掉空白行。
pub fn remove_empty_lines(text: &str) -> String {
    split_lines(text)
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 去掉每行首尾空白。
pub fn trim_all_lines(text: &str) -> String {
    split_lines(text)
        .into_iter()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n")
}

/// 加行号，宽度按最大行号对齐。
pub fn add_line_numbers(text: &str, start: i64) -> String {
    let lines = split_lines(text);
    let start = if start <= 0 { 1 } else { start };
    let last = start + lines.len() as i64 - 1;
    let width = last.to_string().len();
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let number = start + index as i64;
            format!("{number:>width$}. {line}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 去掉行首行号。
pub fn remove_line_numbers(text: &str) -> String {
    let pattern = Regex::new(r"^\s*\d+[.\s:)\]]+\s*").expect("固定正则");
    split_lines(text)
        .into_iter()
        .map(|line| pattern.replace(line, "").to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

/// 标题化：分隔符转空格，每个单词首字母大写。
pub fn title_case_text(text: &str) -> String {
    let spaced = Regex::new(r"[-_]+").expect("固定正则").replace_all(text, " ");
    let collapsed: String = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(collapsed.len());
    let mut previous_was_word = false;
    for ch in collapsed.chars() {
        let is_word = ch.is_ascii_alphanumeric() || ch == '_';
        if ch.is_ascii_alphabetic() && !previous_was_word {
            out.extend(ch.to_uppercase());
        } else {
            out.push(ch);
        }
        previous_was_word = is_word;
    }
    out
}

// ===================== 字符统计 =====================

#[derive(Debug, PartialEq, Eq)]
pub struct CharCountStats {
    pub chars: usize,
    pub chars_no_space: usize,
    pub bytes_utf8: usize,
    pub lines: usize,
    pub chinese: usize,
    pub words: usize,
    pub digits: usize,
    pub spaces: usize,
}

/// 统计字符、字节、行数、中文、英文单词、数字与空白。
pub fn char_count_stats(text: &str) -> CharCountStats {
    let chinese = text
        .chars()
        .filter(|c| ('\u{4e00}'..='\u{9fa5}').contains(c))
        .count();
    let digits = text.chars().filter(|c| c.is_ascii_digit()).count();
    let spaces = text.chars().filter(|c| c.is_whitespace()).count();
    let word_pattern = Regex::new(r"[A-Za-z]+(?:['-][A-Za-z]+)?").expect("固定正则");
    CharCountStats {
        chars: text.chars().count(),
        chars_no_space: text.chars().filter(|c| !c.is_whitespace()).count(),
        bytes_utf8: text.len(),
        lines: if text.is_empty() { 0 } else { split_lines(text).len() },
        chinese,
        words: word_pattern.find_iter(text).count(),
        digits,
        spaces,
    }
}

// ===================== 脱敏 =====================

fn mask_plain_text(input: &str, kind: &str) -> String {
    let phone = Regex::new(r"(\d{3})\d{4}(\d{4})").expect("固定正则");
    let email = Regex::new(
        r"([A-Za-z0-9._%+-]{1,3})[A-Za-z0-9._%+-]*(@[A-Za-z0-9.-]+\.[A-Za-z]{2,})",
    )
    .expect("固定正则");
    let idcard = Regex::new(r"(\d{6})\d{8,10}([\dXx]{2})").expect("固定正则");
    let chinese_name = Regex::new(r"[\u{4e00}-\u{9fa5}]{2,4}").expect("固定正则");
    match kind {
        "phone" => phone.replace_all(input, "${1}****${2}").to_string(),
        "email" => email.replace_all(input, "${1}***${2}").to_string(),
        "idcard" => idcard.replace_all(input, "${1}********${2}").to_string(),
        "name" => chinese_name
            .replace_all(input, |caps: &regex::Captures<'_>| {
                let name = &caps[0];
                let first: String = name.chars().take(1).collect();
                format!("{first}{}", "*".repeat(name.chars().count() - 1))
            })
            .to_string(),
        _ => {
            let step1 = phone.replace_all(input, "${1}****${2}").to_string();
            let step2 = email.replace_all(&step1, "${1}***${2}").to_string();
            idcard.replace_all(&step2, "${1}********${2}").to_string()
        }
    }
}

fn walk_json_mask(value: &Value, fields: &[String]) -> Value {
    match value {
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| walk_json_mask(item, fields)).collect())
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, child) in map {
                if fields.contains(&key.to_lowercase()) {
                    let text = match child {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    out.insert(
                        key.clone(),
                        Value::String(mask_plain_text(&text, &key.to_lowercase())),
                    );
                } else {
                    out.insert(key.clone(), walk_json_mask(child, fields));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// 脱敏入口：`auto` 模式先看是否像 JSON，再看纯文本规则。
pub fn mask_sensitive_text(input: &str, kind: &str, json_fields: &str) -> Result<String, String> {
    let trimmed = input.trim();
    let looks_like_json = trimmed.starts_with('{') || trimmed.starts_with('[');
    if kind == "json" || (kind == "auto" && looks_like_json) {
        let value: Value =
            serde_json::from_str(input).map_err(|error| format!("JSON 解析失败：{error}"))?;
        let fields: Vec<String> = json_fields
            .split(',')
            .map(|field| field.trim().to_lowercase())
            .filter(|field| !field.is_empty())
            .collect();
        return Ok(json_pretty(&walk_json_mask(&value, &fields), "  "));
    }
    Ok(mask_plain_text(input, kind))
}

// ===================== 正则 =====================

#[derive(Debug, PartialEq, Eq)]
pub struct RegexMatch {
    /// 命中位置（按字符计数，等价于 BMP 内的 UTF-16 下标）。
    pub index: usize,
    pub text: String,
    pub groups: Vec<String>,
}

/// 把 JS flags 转成 Rust 正则前缀；不支持的 flags 直接忽略（除 i/m/s 外无对应行为）。
fn regex_with_flags(pattern: &str, flags: &str) -> Result<Regex, String> {
    let mut prefix = String::new();
    for flag in flags.chars() {
        match flag {
            'i' | 'm' | 's' => prefix.push(flag),
            _ => {}
        }
    }
    let full = if prefix.is_empty() {
        pattern.to_string()
    } else {
        format!("(?{prefix}){pattern}")
    };
    Regex::new(&full).map_err(|error| format!("正则表达式无效：{error}"))
}

/// 正则测试：默认补全 `g`，返回全部命中项。
pub fn run_regex(pattern: &str, flags: &str, text: &str) -> Result<(Vec<RegexMatch>, String), String> {
    let normalized_flags = if flags.contains('g') {
        flags.to_string()
    } else {
        format!("{flags}g")
    };
    let regex = regex_with_flags(pattern, &normalized_flags)?;
    let mut matches = Vec::new();
    for caps in regex.captures_iter(text) {
        let Some(whole) = caps.get(0) else { continue };
        let index = text[..whole.start()].chars().count();
        let groups = (1..caps.len())
            .map(|group| {
                caps.get(group)
                    .map(|item| item.as_str().to_string())
                    .unwrap_or_default()
            })
            .collect();
        matches.push(RegexMatch {
            index,
            text: whole.as_str().to_string(),
            groups,
        });
    }
    let summary = format!("匹配 {} 处，flags={normalized_flags}", matches.len());
    Ok((matches, summary))
}

// ===================== 颜色 =====================

/// 颜色转换结果。
pub struct ColorInfo {
    pub hex: String,
    pub rgb: String,
    pub hsl: String,
    pub css_variables: String,
}

/// 以 HEX 为统一中间态解析 `#RGB`、`#RRGGBB`、`rgb(r,g,b)`。
pub fn normalize_hex(input: &str) -> Result<String, String> {
    let raw = input.trim();
    let hex3 = Regex::new(r"(?i)^#?[0-9a-f]{3}$").expect("固定正则");
    if hex3.is_match(raw) {
        let value = raw.trim_start_matches('#');
        let expanded: String = value.chars().flat_map(|c| [c, c]).collect();
        return Ok(format!("#{}", expanded.to_uppercase()));
    }
    let hex6 = Regex::new(r"(?i)^#?[0-9a-f]{6}$").expect("固定正则");
    if hex6.is_match(raw) {
        return Ok(format!("#{}", raw.trim_start_matches('#').to_uppercase()));
    }
    let rgb = Regex::new(r"(?i)rgba?\((\d+),\s*(\d+),\s*(\d+)").expect("固定正则");
    if let Some(caps) = rgb.captures(raw) {
        let mut parts = Vec::new();
        for index in 1..=3 {
            let value: u32 = caps[index].parse().unwrap_or(0).clamp(0, 255);
            parts.push(format!("{value:02X}"));
        }
        return Ok(format!("#{}", parts.join("")));
    }
    Err("颜色格式暂支持 #RGB、#RRGGBB、rgb(r,g,b)".to_string())
}

fn rgb_to_hsl(r: u32, g: u32, b: u32) -> (i32, i32, i32) {
    let (red, green, blue) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) / 2.0;
    if max == min {
        return (0, 0, (lightness * 100.0).round() as i32);
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let mut hue = if max == red {
        (green - blue) / delta + if green < blue { 6.0 } else { 0.0 }
    } else if max == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    hue /= 6.0;
    (
        (hue * 360.0).round() as i32,
        (saturation * 100.0).round() as i32,
        (lightness * 100.0).round() as i32,
    )
}

/// 一次输出 HEX / RGB / HSL / CSS 变量。
pub fn convert_color(input: &str) -> Result<ColorInfo, String> {
    let hex = normalize_hex(input)?;
    let r = u8::from_str_radix(&hex[1..3], 16).expect("已校验十六进制");
    let g = u8::from_str_radix(&hex[3..5], 16).expect("已校验十六进制");
    let b = u8::from_str_radix(&hex[5..7], 16).expect("已校验十六进制");
    let (h, s, l) = rgb_to_hsl(r as u32, g as u32, b as u32);
    Ok(ColorInfo {
        rgb: format!("rgb({r}, {g}, {b})"),
        hsl: format!("hsl({h}, {s}%, {l}%)"),
        css_variables: format!(
            "--color: {hex};\n--color-rgb: {r}, {g}, {b};\n--color-hsl: {h} {s}% {l}%;"
        ),
        hex,
    })
}

// ===================== 随机密码 =====================

const PASSWORD_ALPHABET: &[u8] =
    b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*_-+=";

/// 生成随机密码，长度限制 8~128。
pub fn generate_password(length: usize) -> String {
    let size = length.clamp(8, 128);
    let mut bytes = vec![0u8; size];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes
        .iter()
        .map(|byte| PASSWORD_ALPHABET[(*byte as usize) % PASSWORD_ALPHABET.len()] as char)
        .collect()
}

// ===================== Mock 数据 =====================

const SURNAMES: &[&str] = &[
    "王", "李", "张", "刘", "陈", "杨", "黄", "赵", "周", "吴", "徐", "孙", "马", "朱", "胡", "郭",
    "何", "高", "林", "罗", "郑", "梁", "谢", "宋", "唐", "许", "韩", "冯", "邓", "曹", "彭", "曾",
    "肖", "田", "董", "袁", "潘", "于", "蒋", "蔡", "余", "杜", "叶", "程", "苏", "魏", "吕", "丁",
    "任", "沈",
];

const NAME_CHARS: &[&str] = &[
    "伟", "芳", "娜", "秀", "敏", "静", "丽", "强", "磊", "军", "洋", "勇", "艳", "杰", "娟", "涛",
    "明", "超", "秀", "英", "华", "文", "慧", "玉", "萍", "红", "鹏", "宇", "婷", "霞", "建", "亮",
    "雷", "东", "波", "辉", "俊", "峰", "飞", "平", "阳", "健", "斌", "琳", "鑫", "云", "龙", "浩",
    "刚", "帆",
];

const PROVINCES: &[&str] = &[
    "北京", "上海", "天津", "重庆", "河北", "山西", "辽宁", "吉林", "黑龙江", "江苏", "浙江",
    "安徽", "福建", "江西", "山东", "河南", "湖北", "湖南", "广东", "海南", "四川", "贵州",
    "云南", "陕西", "甘肃", "青海", "台湾", "内蒙古", "广西", "西藏", "宁夏", "新疆",
];

const STREET_WORDS: &[&str] = &[
    "中山", "人民", "建设", "解放", "胜利", "和平", "光明", "新华", "文化", "民主", "工业", "朝阳",
    "东风", "西湖", "南京", "北京", "上海", "天府", "长江", "黄河", "春天", "幸福", "平安", "富强",
];

const STREET_TYPES: &[&str] = &["路", "街", "大道", "巷", "弄"];

const EMAIL_DOMAINS: &[&str] = &[
    "qq.com", "163.com", "126.com", "gmail.com", "outlook.com", "hotmail.com", "sina.com",
    "sohu.com", "yahoo.com", "foxmail.com",
];

const MOBILE_PREFIXES: &[&str] = &[
    "130", "131", "132", "133", "134", "135", "136", "137", "138", "139", "145", "147", "149",
    "150", "151", "152", "153", "155", "156", "157", "158", "159", "162", "165", "166", "167",
    "170", "171", "172", "173", "175", "176", "177", "178", "180", "181", "182", "183", "184",
    "185", "186", "187", "188", "189", "190", "191", "192", "193", "195", "196", "197", "198",
    "199",
];

const ID_CARD_AREA_CODES: &[&str] = &[
    "110101", "110102", "310101", "310104", "320101", "320102", "330101", "330102", "440101",
    "440103", "440104", "440105", "500101", "500102", "510101", "510104", "610101", "610102",
];

fn random_int(min: i64, max: i64) -> i64 {
    if max <= min {
        return min;
    }
    rand::thread_rng().gen_range(min..=max)
}

fn random_item<'a>(items: &'a [&'a str]) -> &'a str {
    items[random_int(0, items.len() as i64 - 1) as usize]
}

/// 生成一条 Mock 名称。
pub fn random_name() -> String {
    let length = if rand::thread_rng().gen_bool(0.5) { 2 } else { 3 };
    let mut name = random_item(SURNAMES).to_string();
    for _ in 1..length {
        name.push_str(random_item(NAME_CHARS));
    }
    name
}

/// 生成一条 Mock 邮箱。
pub fn random_email() -> String {
    format!("user{}@{}", random_int(1000, 99999), random_item(EMAIL_DOMAINS))
}

/// 生成一条 Mock 手机号。
pub fn random_phone() -> String {
    format!("{}{:08}", random_item(MOBILE_PREFIXES), random_int(0, 99_999_999))
}

/// 生成一条 Mock 身份证（校验位随机，保持参考实现的轻量语义）。
pub fn random_id_card() -> String {
    let area = random_item(ID_CARD_AREA_CODES);
    let birth_year = random_int(1970, 2005);
    let birth_date = format!(
        "{birth_year}{:02}{:02}",
        random_int(1, 12),
        random_int(1, 28)
    );
    let sequence = format!("{:03}", random_int(1, 999));
    let check = random_item(&["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "X"]);
    format!("{area}{birth_date}{sequence}{check}")
}

/// 生成一条 Mock 地址。
pub fn random_address() -> String {
    let province = random_item(PROVINCES);
    let city = random_item(&["市", "县"]);
    let district = random_item(&["区", "县", "市"]);
    let street = format!("{}{}", random_item(STREET_WORDS), random_item(STREET_TYPES));
    let number = random_int(1, 999);
    let building = random_int(1, 30);
    let unit = random_int(1, 6);
    let room = format!("{:02}{:02}", random_int(1, 99), random_int(1, 10));
    format!("{province}省{city}{district}{street}{number}号{building}栋{unit}单元{room}")
}

/// 生成一条 Mock ISO 日期，区间为 1970-01-01 到当前时间。
pub fn random_date() -> String {
    let start = 0i64; // 1970-01-01T00:00:00Z 附近的近似起点
    let end = now_unix_millis();
    format_iso_utc(random_int(start, end))
}

/// Unix 毫秒 -> `YYYY-MM-DDTHH:MM:SS.sssZ`。
pub fn format_iso_utc(millis: i64) -> String {
    let days = millis.div_euclid(86_400_000);
    let rem = millis.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    let ms = rem % 1000;
    format!(
        "{year:04}-{}-{}T{}:{}:{}.{}Z",
        pad2(month),
        pad2(day),
        pad2(hour),
        pad2(minute),
        pad2(second),
        pad3(ms)
    )
}

/// 生成指定类型的 Mock 值。
pub fn generate_mock_value(kind: usize) -> String {
    match kind {
        0 => random_name(),
        1 => random_email(),
        2 => random_phone(),
        3 => random_id_card(),
        4 => random_address(),
        5 => crate::basic_tools::uuid_v4(),
        _ => random_date(),
    }
}

/// 生成并序列化 Mock 数据，返回 (输出文本, 摘要)。
pub fn build_mock_data(kind: usize, count: i64, format: usize) -> (String, String) {
    let count = count.clamp(1, 1000);
    let values: Vec<String> = (0..count).map(|_| generate_mock_value(kind)).collect();
    let output = match format {
        1 => json_pretty(
            &Value::Array(values.iter().cloned().map(Value::String).collect()),
            "  ",
        ),
        2 => values
            .iter()
            .map(|value| format!("\"{}\"", value.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(",\n"),
        3 => values
            .iter()
            .map(|value| serde_json::to_string(value).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => values.join("\n"),
    };
    let kind_label = ["name", "email", "phone", "idcard", "address", "uuid", "date"][kind.min(6)];
    let format_label = ["lines", "json", "csv", "jsonlines"][format.min(3)];
    let summary = format!(
        "类型: {kind_label}\n数量: {}\n格式: {format_label}\n首条样例: {}",
        values.len(),
        values.first().cloned().unwrap_or_else(|| "无".to_string())
    );
    (output, summary)
}

// ===================== 文本对比 =====================

pub const DIFF_EQUAL: &str = "equal";
pub const DIFF_INSERT: &str = "insert";
pub const DIFF_DELETE: &str = "delete";
pub const DIFF_CHANGE: &str = "change";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffOpKind {
    Equal,
    Insert,
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffOp<T> {
    pub kind: DiffOpKind,
    pub value: T,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffRow {
    pub left: Option<String>,
    pub right: Option<String>,
    pub kind: &'static str,
    pub left_no: Option<usize>,
    pub right_no: Option<usize>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct DiffSummary {
    pub equal: usize,
    pub insert: usize,
    pub delete: usize,
    pub change: usize,
    pub total: usize,
}

/// Myers 差分，按元素精确相等比较；行级 / 字符级共用。
pub fn myers_diff<T: PartialEq + Clone>(left: &[T], right: &[T]) -> Vec<DiffOp<T>> {
    let left_len = left.len();
    let right_len = right.len();
    let max_distance = left_len + right_len;
    let offset = max_distance as i64;
    let mut diagonal = vec![0i64; 2 * max_distance + 1];
    let mut trace: Vec<Vec<i64>> = Vec::new();

    for distance in 0..=max_distance as i64 {
        let mut next = diagonal.clone();
        let mut k = -distance;
        while k <= distance {
            let index = (offset + k) as usize;
            let x_start = if k == -distance
                || (k != distance
                    && diagonal[(offset + k - 1) as usize] < diagonal[(offset + k + 1) as usize])
            {
                diagonal[(offset + k + 1) as usize]
            } else {
                diagonal[(offset + k - 1) as usize] + 1
            };
            let mut x = x_start;
            let mut y = x - k;
            while x < left_len as i64
                && y >= 0
                && y < right_len as i64
                && left[x as usize] == right[y as usize]
            {
                x += 1;
                y += 1;
            }
            next[index] = x;
            if x >= left_len as i64 && y >= right_len as i64 {
                trace.push(next);
                return backtrack(&trace, left, right, offset);
            }
            k += 2;
        }
        trace.push(next.clone());
        diagonal = next;
    }
    backtrack(&trace, left, right, offset)
}

fn backtrack<T: PartialEq + Clone>(
    trace: &[Vec<i64>],
    left: &[T],
    right: &[T],
    offset: i64,
) -> Vec<DiffOp<T>> {
    let mut x = left.len() as i64;
    let mut y = right.len() as i64;
    let mut ops: Vec<DiffOp<T>> = Vec::new();

    for distance in (1..trace.len()).rev() {
        let distance = distance as i64;
        let previous = &trace[(distance - 1) as usize];
        let k = x - y;
        let previous_k = if k == -distance
            || (k != distance
                && previous[(offset + k - 1) as usize] < previous[(offset + k + 1) as usize])
        {
            k + 1
        } else {
            k - 1
        };
        let previous_x = previous[(offset + previous_k) as usize];
        let previous_y = previous_x - previous_k;

        while x > previous_x && y > previous_y {
            ops.push(DiffOp {
                kind: DiffOpKind::Equal,
                value: left[(x - 1) as usize].clone(),
            });
            x -= 1;
            y -= 1;
        }
        if x == previous_x && y > 0 {
            ops.push(DiffOp {
                kind: DiffOpKind::Insert,
                value: right[(y - 1) as usize].clone(),
            });
            y -= 1;
        } else if x > 0 {
            ops.push(DiffOp {
                kind: DiffOpKind::Delete,
                value: left[(x - 1) as usize].clone(),
            });
            x -= 1;
        }
    }

    while x > 0 && y > 0 {
        ops.push(DiffOp {
            kind: DiffOpKind::Equal,
            value: left[(x - 1) as usize].clone(),
        });
        x -= 1;
        y -= 1;
    }
    while x > 0 {
        ops.push(DiffOp {
            kind: DiffOpKind::Delete,
            value: left[(x - 1) as usize].clone(),
        });
        x -= 1;
    }
    while y > 0 {
        ops.push(DiffOp {
            kind: DiffOpKind::Insert,
            value: right[(y - 1) as usize].clone(),
        });
        y -= 1;
    }
    ops.reverse();
    ops
}

/// 把差异操作合并成左右并排的行。
pub fn ops_to_side_by_side_rows(ops: &[DiffOp<String>]) -> Vec<DiffRow> {
    let mut rows: Vec<(Option<String>, Option<String>, &'static str)> = Vec::new();
    let mut deletes: Vec<String> = Vec::new();
    let mut inserts: Vec<String> = Vec::new();

    let flush = |rows: &mut Vec<(Option<String>, Option<String>, &'static str)>,
                 deletes: &mut Vec<String>,
                 inserts: &mut Vec<String>| {
        let max = deletes.len().max(inserts.len());
        for index in 0..max {
            let left = deletes.get(index).cloned();
            let right = inserts.get(index).cloned();
            let kind = match (&left, &right) {
                (Some(_), Some(_)) => DIFF_CHANGE,
                (Some(_), None) => DIFF_DELETE,
                (None, Some(_)) => DIFF_INSERT,
                (None, None) => DIFF_EQUAL,
            };
            rows.push((left, right, kind));
        }
        deletes.clear();
        inserts.clear();
    };

    for op in ops {
        match op.kind {
            DiffOpKind::Equal => {
                flush(&mut rows, &mut deletes, &mut inserts);
                rows.push((Some(op.value.clone()), Some(op.value.clone()), DIFF_EQUAL));
            }
            DiffOpKind::Delete => deletes.push(op.value.clone()),
            DiffOpKind::Insert => inserts.push(op.value.clone()),
        }
    }
    flush(&mut rows, &mut deletes, &mut inserts);

    let mut left_no = 0usize;
    let mut right_no = 0usize;
    rows.into_iter()
        .map(|(left, right, kind)| {
            let left_index = if left.is_some() {
                left_no += 1;
                Some(left_no)
            } else {
                None
            };
            let right_index = if right.is_some() {
                right_no += 1;
                Some(right_no)
            } else {
                None
            };
            DiffRow {
                left,
                right,
                kind,
                left_no: left_index,
                right_no: right_index,
            }
        })
        .collect()
}

/// 并排行对比。
pub fn build_side_by_side_diff(left_text: &str, right_text: &str) -> Vec<DiffRow> {
    let left: Vec<String> = split_lines(left_text).into_iter().map(str::to_string).collect();
    let right: Vec<String> = split_lines(right_text).into_iter().map(str::to_string).collect();
    let ops = myers_diff(&left, &right);
    ops_to_side_by_side_rows(&ops)
}

/// 统计各行类型数量。
pub fn summarize_diff_rows(rows: &[DiffRow]) -> DiffSummary {
    let mut summary = DiffSummary::default();
    for row in rows {
        summary.total += 1;
        match row.kind {
            DIFF_EQUAL => summary.equal += 1,
            DIFF_INSERT => summary.insert += 1,
            DIFF_DELETE => summary.delete += 1,
            _ => summary.change += 1,
        }
    }
    summary
}

/// JSON 模式下先格式化再对比，非法时记录错误并回退原文。
pub fn normalize_diff_input(text: &str, json_mode: bool) -> (String, Option<String>) {
    if !json_mode || text.trim().is_empty() {
        return (text.to_string(), None);
    }
    match crate::format_tools::format_json(text, "  ") {
        Ok(formatted) => (formatted, None),
        Err(error) => (text.to_string(), Some(error)),
    }
}

/// 输出可读的并排行文本。
pub fn serialize_diff_rows(rows: &[DiffRow]) -> String {
    rows.iter()
        .map(|row| {
            let left_no = row
                .left_no
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string());
            let right_no = row
                .right_no
                .map(|value| value.to_string())
                .unwrap_or_else(|| "-".to_string());
            format!(
                "[{}] L{}:{} | R{}:{}",
                row.kind,
                left_no,
                row.left.clone().unwrap_or_default(),
                right_no,
                row.right.clone().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 差异汇总文本。
pub fn format_diff_summary(summary: &DiffSummary) -> String {
    format!(
        "总行数: {}\n相同: {}\n新增: {}\n删除: {}\n修改: {}",
        summary.total, summary.equal, summary.insert, summary.delete, summary.change
    )
}

// ===================== 界面 =====================

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "text" => ui_text(ui, state),
        "text-sort" => ui_text_sort(ui, state),
        "charcount" => ui_charcount(ui, state),
        "mask" => ui_mask(ui, state),
        "regex" => ui_regex(ui, state),
        "color" => ui_color(ui, state),
        "password" => ui_password(ui, state),
        "mock" => ui_mock(ui, state),
        "diff" => ui_diff(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "text" => state.text.snapshot(),
        "text-sort" => state.text_sort.snapshot(),
        "charcount" => state.charcount.snapshot(),
        "mask" => state.mask.snapshot(),
        "regex" => state.regex.snapshot(),
        "color" => state.color.snapshot(),
        "password" => state.password.snapshot(),
        "mock" => Snapshot {
            input: format!("类型 {} × {}", state.mock.kind, state.mock.count),
            output: state.mock.output.clone(),
            extra: state.mock.extra.clone(),
        },
        "diff" => Snapshot {
            input: format!("{}\n---\n{}", state.diff.left, state.diff.right),
            output: state.diff.output.clone(),
            extra: state.diff.extra.clone(),
        },
        _ => Snapshot::default(),
    }
}

fn ui_text(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.text;
    ui_kit::page(ui, "文本处理", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "去重"),
                    (1, "反转行序"),
                    (2, "去空行"),
                    (3, "去首尾空格"),
                    (4, "加行号"),
                    (5, "去掉行号"),
                    (6, "标题化"),
                ],
            );
            ui.checkbox(&mut st.flag, "大小写敏感（去重）");
            ui.text("起始行号").text_sm().muted();
            ui.text_input(&mut st.param).w(64).placeholder("1");
            if ui.button("执行").primary().clicked() {
                let start = st.param.trim().parse::<i64>().unwrap_or(1);
                let output = match st.choice {
                    0 => deduplicate(&st.input, st.flag, false),
                    1 => reverse_lines(&st.input),
                    2 => remove_empty_lines(&st.input),
                    3 => trim_all_lines(&st.input),
                    4 => add_line_numbers(&st.input, start),
                    5 => remove_line_numbers(&st.input),
                    _ => title_case_text(&st.input),
                };
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "每行一条文本", 6);
        ui_kit::output_block(ui, "结果", &mut st.output, 7);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_text_sort(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.text_sort;
    ui_kit::page(ui, "文本排序", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "升序"),
                    (1, "降序"),
                    (2, "长度升序"),
                    (3, "长度降序"),
                    (4, "随机打乱"),
                    (5, "反转行序"),
                    (6, "去空行"),
                    (7, "加行号"),
                    (8, "标题化"),
                ],
            );
            ui.checkbox(&mut st.flag, "大小写敏感");
            if ui.button("执行").primary().clicked() {
                let start = st.param.trim().parse::<i64>().unwrap_or(1);
                let output = match st.choice {
                    0 => sort_lines(&st.input, SortOrder::Asc, st.flag),
                    1 => sort_lines(&st.input, SortOrder::Desc, st.flag),
                    2 => sort_lines(&st.input, SortOrder::LengthAsc, st.flag),
                    3 => sort_lines(&st.input, SortOrder::LengthDesc, st.flag),
                    4 => sort_lines(&st.input, SortOrder::Random, st.flag),
                    5 => reverse_lines(&st.input),
                    6 => remove_empty_lines(&st.input),
                    7 => add_line_numbers(&st.input, start),
                    _ => title_case_text(&st.input),
                };
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "每行一条文本", 6);
        ui_kit::output_block(ui, "结果", &mut st.output, 7);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_charcount(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.charcount;
    ui_kit::page(ui, "字符统计", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("统计").primary().clicked() {
                let stats = char_count_stats(&st.input);
                let output = format!(
                    "字符数: {}\n不含空白字符数: {}\nUTF-8 字节数: {}\n行数: {}\n中文字符: {}\n英文单词: {}\n数字: {}\n空白: {}",
                    stats.chars,
                    stats.chars_no_space,
                    stats.bytes_utf8,
                    stats.lines,
                    stats.chinese,
                    stats.words,
                    stats.digits,
                    stats.spaces
                );
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "输入", &mut st.input, "粘贴要统计的文本", 6);
        ui_kit::output_block(ui, "统计结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_mask(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.mask;
    if st.param.is_empty() {
        st.param = "phone,idcard,email,name,password,token".to_string();
    }
    ui_kit::page(ui, "数据脱敏", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "自动"),
                    (1, "手机号"),
                    (2, "邮箱"),
                    (3, "身份证"),
                    (4, "姓名"),
                    (5, "JSON 字段"),
                ],
            );
            if ui.button("脱敏").primary().clicked() {
                let kind = ["auto", "phone", "email", "idcard", "name", "json"][st.choice.min(5)];
                match mask_sensitive_text(&st.input, kind, &st.param) {
                    Ok(output) => st.done(output, format!("脱敏类型：{kind}")),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(ui, "JSON 字段（逗号分隔）", &mut st.param, "phone,email,name", 1);
        ui_kit::input_block(ui, "输入", &mut st.input, "粘贴纯文本或 JSON", 6);
        ui_kit::output_block(ui, "结果", &mut st.output, 7);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_regex(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.regex;
    ui_kit::page(ui, "正则测试", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.text("flags").text_sm().muted();
            ui.text_input(&mut st.param).w(80).placeholder("g/i/m/s");
            if ui.button("测试").primary().clicked() {
                let Some((pattern, text)) = st.input.split_once("---") else {
                    st.fail("输入格式应为：pattern /flags --- 待匹配文本");
                    return;
                };
                let (pattern, flags) = match pattern.split_once('/') {
                    Some((pattern, flags)) => (pattern, flags),
                    None => (pattern, ""),
                };
                let flags = if flags.trim().is_empty() {
                    st.param.as_str()
                } else {
                    flags.trim()
                };
                match run_regex(pattern.trim(), flags.trim(), text) {
                    Ok((matches, summary)) => {
                        let output = matches
                            .iter()
                            .map(|item| {
                                format!(
                                    "序号 {}: {}  分组: {:?}",
                                    item.index,
                                    item.text,
                                    item.groups
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        st.done(output, summary);
                    }
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(
            ui,
            "输入",
            &mut st.input,
            r"\d+---订单 123 和 456",
            4,
        );
        ui_kit::output_block(ui, "匹配结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_color(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.color;
    ui_kit::page(ui, "颜色转换", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("转换").primary().clicked() {
                match convert_color(&st.input) {
                    Ok(info) => {
                        let output = format!(
                            "HEX: {}\nRGB: {}\nHSL: {}\n\nCSS 变量:\n{}",
                            info.hex, info.rgb, info.hsl, info.css_variables
                        );
                        st.done(output, "");
                    }
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_line(ui, "输入", &mut st.input, "#0EA5E9 或 rgb(14, 165, 233)");
        ui_kit::output_block(ui, "结果", &mut st.output, 8);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_password(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.password;
    if st.param.is_empty() {
        st.param = "20".to_string();
    }
    ui_kit::page(ui, "随机密码", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.text("长度（8~128）").text_sm().muted();
            ui.text_input(&mut st.param).w(80).placeholder("20");
            if ui.button("生成").primary().clicked() {
                let length = st.param.trim().parse::<usize>().unwrap_or(20);
                let password = generate_password(length);
                let length_bytes = password.len();
                st.done(password, format!("实际长度 {length_bytes}（限制 8~128）"));
            }
            ui_kit::copy_button(ui, "复制密码", &st.output.clone());
        });
        ui_kit::output_block(ui, "密码", &mut st.output, 3);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_mock(ui: &mut Ui<'_>, state: &mut State) {
    let mock = &mut state.mock;
    if mock.count.is_empty() {
        mock.count = "10".to_string();
    }
    ui_kit::page(ui, "Mock 数据", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut mock.kind,
                &[
                    (0usize, "姓名"),
                    (1, "邮箱"),
                    (2, "手机号"),
                    (3, "身份证"),
                    (4, "地址"),
                    (5, "UUID"),
                    (6, "日期"),
                ],
            );
            ui.select(
                &mut mock.format,
                &[(0usize, "lines"), (1, "json"), (2, "csv"), (3, "jsonlines")],
            );
            ui.text("数量（1~1000）").text_sm().muted();
            ui.text_input(&mut mock.count).w(80).placeholder("10");
            if ui.button("生成").primary().clicked() {
                let count = mock.count.trim().parse::<i64>().unwrap_or(10);
                let (output, summary) = build_mock_data(mock.kind, count, mock.format);
                mock.output = output;
                mock.extra = summary;
                mock.error = None;
            }
            ui_kit::copy_button(ui, "复制结果", &mock.output.clone());
        });
        ui_kit::output_block(ui, "结果", &mut mock.output, 8);
        ui_kit::status(ui, mock.error.as_deref(), &mock.extra);
    });
}

fn ui_diff(ui: &mut Ui<'_>, state: &mut State) {
    let diff = &mut state.diff;
    ui_kit::page(ui, "文本对比", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(&mut diff.mode, &[(0usize, "文本对比"), (1, "JSON 对比")]);
            if ui.button("对比").primary().clicked() {
                let json_mode = diff.mode == 1;
                let (left, left_error) = normalize_diff_input(&diff.left, json_mode);
                let (right, right_error) = normalize_diff_input(&diff.right, json_mode);
                let rows = build_side_by_side_diff(&left, &right);
                let summary = summarize_diff_rows(&rows);
                let output = serialize_diff_rows(&rows);
                let mut extra = format_diff_summary(&summary);
                if let Some(error) = left_error {
                    extra.push_str(&format!("\n左侧 JSON 错误: {error}"));
                }
                if let Some(error) = right_error {
                    extra.push_str(&format!("\n右侧 JSON 错误: {error}"));
                }
                diff.output = output;
                diff.extra = extra;
                diff.error = None;
            }
            if ui.button("左应用到右").outline().clicked() {
                diff.right = diff.left.clone();
                diff.extra = "已把左侧内容覆盖到右侧".to_string();
            }
            if ui.button("右应用到左").outline().clicked() {
                diff.left = diff.right.clone();
                diff.extra = "已把右侧内容覆盖到左侧".to_string();
            }
            ui_kit::copy_button(ui, "复制差异", &diff.output.clone());
        });
        ui.row().w_fill().gap(8).children(|ui| {
            ui.column().w_fill().gap(4).children(|ui| {
                ui_kit::input_block(ui, "左侧文本", &mut diff.left, "原文", 7);
            });
            ui.column().w_fill().gap(4).children(|ui| {
                ui_kit::input_block(ui, "右侧文本", &mut diff.right, "新文本", 7);
            });
        });
        ui_kit::output_block(ui, "差异明细", &mut diff.output, 8);
        ui_kit::status(ui, diff.error.as_deref(), &diff.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_and_sort_lines() {
        assert_eq!(deduplicate("a\nA\nb", false, false), "a\nb");
        assert_eq!(deduplicate("a\nA\nb", true, false), "a\nA\nb");
        assert_eq!(sort_lines("b\na\nc", SortOrder::Asc, true), "a\nb\nc");
        assert_eq!(sort_lines("b\na\nc", SortOrder::Desc, true), "c\nb\na");
        assert_eq!(sort_lines("bbb\na\ncc", SortOrder::LengthAsc, true), "a\ncc\nbbb");
        assert_eq!(reverse_lines("1\n2"), "2\n1");
        assert_eq!(remove_empty_lines("1\n\n2"), "1\n2");
        assert_eq!(trim_all_lines(" 1 \n 2 "), "1\n2");
    }

    #[test]
    fn line_numbers_roundtrip() {
        let numbered = add_line_numbers("a\nb", 9);
        assert_eq!(numbered, " 9. a\n10. b");
        assert_eq!(remove_line_numbers(&numbered), "a\nb");
    }

    #[test]
    fn title_case_words() {
        assert_eq!(title_case_text("hello_world-foo"), "Hello World Foo");
    }

    #[test]
    fn char_count_matches_reference() {
        let stats = char_count_stats("你好 a1\nb");
        assert_eq!(stats.chars, 7);
        assert_eq!(stats.bytes_utf8, 11);
        assert_eq!(stats.lines, 2);
        assert_eq!(stats.chinese, 2);
        assert_eq!(stats.words, 2);
        assert_eq!(stats.digits, 1);
        assert_eq!(stats.spaces, 2);
    }

    #[test]
    fn mask_plain_and_json() {
        assert_eq!(
            mask_plain_text("13800138000", "auto"),
            "138****8000"
        );
        assert_eq!(
            mask_plain_text("zhangsan@example.com", "email"),
            "zha***@example.com"
        );
        assert_eq!(mask_plain_text("张三丰", "name"), "张**");
        let masked = mask_sensitive_text(
            "{\"phone\":\"13800138000\",\"note\":\"ok\"}",
            "auto",
            "phone,email",
        )
        .unwrap();
        assert!(masked.contains("138****8000"));
        assert!(masked.contains("\"note\": \"ok\""));
    }

    #[test]
    fn regex_finds_all_matches_by_default() {
        let (matches, summary) = run_regex(r"\d+", "", "a1 b22").unwrap();
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].text, "1");
        assert_eq!(matches[1].index, 4);
        assert_eq!(summary, "匹配 2 处，flags=g");
        let (matches, _) = run_regex(r"([a-z])(\d)", "g", "a1 b2").unwrap();
        assert_eq!(matches[0].groups, vec!["a".to_string(), "1".to_string()]);
        assert!(run_regex("(", "", "x").is_err());
    }

    #[test]
    fn color_conversions() {
        let info = convert_color("#0ea5e9").unwrap();
        assert_eq!(info.hex, "#0EA5E9");
        assert_eq!(info.rgb, "rgb(14, 165, 233)");
        let short = convert_color("#abc").unwrap();
        assert_eq!(short.hex, "#AABBCC");
        let rgb = convert_color("rgb(255, 0, 0)").unwrap();
        assert_eq!(rgb.hex, "#FF0000");
        assert!(convert_color("reddish").is_err());
    }

    #[test]
    fn password_length_is_clamped() {
        assert_eq!(generate_password(4).len(), 8);
        assert_eq!(generate_password(20).len(), 20);
        assert_eq!(generate_password(500).len(), 128);
    }

    #[test]
    fn mock_data_respects_count_and_format() {
        let (output, summary) = build_mock_data(2, 3, 0);
        assert_eq!(output.lines().count(), 3);
        assert!(summary.contains("数量: 3"));
        let (json, _) = build_mock_data(5, 2, 1);
        let value: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value.as_array().unwrap().len(), 2);
        let (_, clamped) = build_mock_data(0, 5000, 0);
        assert!(clamped.contains("数量: 1000"));
    }

    #[test]
    fn iso_format_utc_known_value() {
        assert_eq!(format_iso_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_iso_utc(1_700_000_000_000), "2023-11-14T22:13:20.000Z");
    }

    #[test]
    fn myers_diff_matches_reference_rows() {
        let rows = build_side_by_side_diff("a\nb\nc", "a\nB\nc");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].kind, DIFF_CHANGE);
        assert_eq!(rows[1].left.as_deref(), Some("b"));
        assert_eq!(rows[1].right.as_deref(), Some("B"));
        let summary = summarize_diff_rows(&rows);
        assert_eq!(summary.equal, 2);
        assert_eq!(summary.change, 1);
        assert_eq!(summary.total, 3);
    }

    #[test]
    fn myers_diff_pure_insert() {
        let rows = build_side_by_side_diff("a\nc", "a\nb\nc");
        let summary = summarize_diff_rows(&rows);
        assert_eq!(summary.insert, 1);
        assert_eq!(summary.delete, 0);
        assert_eq!(summary.equal, 2);
    }

    #[test]
    fn json_mode_normalizes_before_diff() {
        let (left, error) = normalize_diff_input("{\"a\":1}", true);
        assert!(error.is_none());
        assert_eq!(left, "{\n  \"a\": 1\n}");
        let (_, error) = normalize_diff_input("{bad", true);
        assert!(error.is_some());
    }
}
