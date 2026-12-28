//! 时间类工具：Unix 时间戳互转、日期计算、Cron 解析。
//! 语义对齐参考实现 `core-time.ts`、`core-legacy.ts` 与 Python 版 `tools_m32_utils.js`。

use cpui::Ui;

use crate::ui_kit::{self, Snapshot, TextState};
use crate::util::{civil_from_days, days_from_civil, now_unix_millis, pad2, pad3, split_lines};

#[derive(Default)]
pub struct State {
    pub time: TimeState,
    /// choice: 0 日期差，1 加减天数，2 加减周，3 加减月，4 加减年，5 星期与周数，6 年龄，7 日期信息。
    pub datecalc: TextState,
    pub cron: TextState,
}

#[derive(Default)]
pub struct TimeState {
    pub input: String,
    /// choice: 0 自动，1 Unix 秒，2 Unix 毫秒，3 Unix 纳秒，4 标准时间。
    pub mode: usize,
    /// choice: 0 UTC，1 UTC+8。
    pub tz: usize,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
}

impl TimeState {
    fn tz_offset_ms(&self) -> i64 {
        if self.tz == 1 { 8 * 3_600_000 } else { 0 }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            input: self.input.clone(),
            output: self.output.clone(),
            extra: self.extra.clone(),
        }
    }
}

// ===================== Unix 时间转换 =====================

/// 按字符长度判断输入像秒 / 毫秒 / 纳秒 / 标准时间。
pub fn detect_time_input_type(text: &str) -> (&'static str, &'static str) {
    let value = text.trim();
    if value.is_empty() {
        return ("auto", "空");
    }
    let digits_only = value
        .strip_prefix('-')
        .unwrap_or(value)
        .chars()
        .all(|c| c.is_ascii_digit());
    if digits_only {
        let length = value.trim_start_matches('-').len();
        if length <= 10 {
            return ("unix_s", "Unix时间戳(秒)");
        }
        if length <= 13 {
            return ("unix_ms", "Unix时间戳(毫秒)");
        }
        return ("unix_ns", "Unix时间戳(纳秒)");
    }
    ("datetime", "标准时间")
}

/// 解析标准时间文本 `YYYY-MM-DD HH:mm:ss[.SSS]` 为 (年, 月, 日, 时, 分, 秒, 毫秒)。
pub fn parse_date_time(text: &str) -> Result<(i64, i64, i64, i64, i64, i64, i64), String> {
    let raw = text.trim();
    let (date_part, time_part) = raw
        .split_once(['T', ' '])
        .ok_or_else(|| "标准时间格式应为 YYYY-MM-DD HH:mm:ss 或带毫秒 .SSS".to_string())?;
    let date_parts: Vec<&str> = date_part.split('-').collect();
    if date_parts.len() != 3 || date_parts.iter().any(|part| part.len() != 2 && part.len() != 4) {
        return Err("标准时间格式应为 YYYY-MM-DD HH:mm:ss 或带毫秒 .SSS".to_string());
    }
    let year: i64 = date_parts[0].parse().map_err(|_| "年份无效".to_string())?;
    let month: i64 = date_parts[1].parse().map_err(|_| "月份无效".to_string())?;
    let day: i64 = date_parts[2].parse().map_err(|_| "日期无效".to_string())?;

    let (hms, fraction) = match time_part.split_once('.') {
        Some((hms, fraction)) => (hms, Some(fraction)),
        None => (time_part, None),
    };
    let time_parts: Vec<&str> = hms.split(':').collect();
    if time_parts.len() != 3 {
        return Err("标准时间格式应为 YYYY-MM-DD HH:mm:ss 或带毫秒 .SSS".to_string());
    }
    let hour: i64 = time_parts[0].parse().map_err(|_| "小时无效".to_string())?;
    let minute: i64 = time_parts[1].parse().map_err(|_| "分钟无效".to_string())?;
    let second: i64 = time_parts[2].parse().map_err(|_| "秒无效".to_string())?;
    let millis = match fraction {
        Some(text) => {
            if text.is_empty() || text.len() > 3 || !text.chars().all(|c| c.is_ascii_digit()) {
                return Err("毫秒应为 1-3 位数字".to_string());
            }
            let padded = format!("{text:0<3}");
            padded.parse().map_err(|_| "毫秒无效".to_string())?
        }
        None => 0,
    };
    Ok((year, month, day, hour, minute, second, millis))
}

/// 解析结果。
pub struct ParsedTime {
    pub unix_millis: Option<i64>,
    pub nanos_within_second: i64,
    pub label: String,
    pub error: Option<String>,
}

/// 解析用户输入，得到 Unix 毫秒与该秒内的纳秒余数。
pub fn parse_time_input(
    text: &str,
    mode: usize,
    tz_offset_ms: i64,
) -> ParsedTime {
    let raw = text.trim();
    if raw.is_empty() {
        return ParsedTime {
            unix_millis: None,
            nanos_within_second: 0,
            label: "空".to_string(),
            error: None,
        };
    }
    let (detected_kind, detected_label) = match mode {
        1 => ("unix_s", "Unix时间戳(秒)"),
        2 => ("unix_ms", "Unix时间戳(毫秒)"),
        3 => ("unix_ns", "Unix时间戳(纳秒)"),
        4 => ("datetime", "标准时间"),
        _ => detect_time_input_type(raw),
    };
    let label = if mode == 0 {
        format!("自动识别：{detected_label}")
    } else {
        "手动选择".to_string()
    };

    let parsed: Result<(i64, i64), String> = match detected_kind {
        "unix_s" => raw
            .parse::<i64>()
            .map(|seconds| seconds.saturating_mul(1000))
            .map(|millis| (millis, 0))
            .map_err(|_| "Unix 秒时间戳应为整数".to_string()),
        "unix_ms" => raw
            .parse::<i64>()
            .map(|millis| (millis, millis.rem_euclid(1000) * 1_000_000))
            .map_err(|_| "Unix 毫秒时间戳应为整数".to_string()),
        "unix_ns" => raw
            .parse::<i128>()
            .map(|nanos| {
                let seconds = nanos.div_euclid(1_000_000_000);
                let rest = nanos.rem_euclid(1_000_000_000);
                let millis = seconds * 1000 + rest / 1_000_000;
                (
                    i64::try_from(millis).unwrap_or_else(|_| if millis < 0 { i64::MIN } else { i64::MAX }),
                    rest as i64,
                )
            })
            .map_err(|_| "Unix 纳秒时间戳应为整数".to_string()),
        _ => parse_date_time(raw).map(|(year, month, day, hour, minute, second, millis)| {
            let days = days_from_civil(year, month, day);
            let utc_millis = days * 86_400_000
                + hour * 3_600_000
                + minute * 60_000
                + second * 1000
                + millis;
            let unix_millis = utc_millis - tz_offset_ms;
            (unix_millis, unix_millis.rem_euclid(1000) * 1_000_000)
        }),
    };

    match parsed {
        Ok((unix_millis, nanos)) => ParsedTime {
            unix_millis: Some(unix_millis),
            nanos_within_second: nanos,
            label,
            error: None,
        },
        Err(error) => ParsedTime {
            unix_millis: None,
            nanos_within_second: 0,
            label,
            error: Some(error),
        },
    }
}

/// Unix 毫秒 -> 标准时间文本（可按时区偏移）。
pub fn format_unix_millis(unix_millis: i64, tz_offset_ms: i64, with_millis: bool) -> String {
    let adjusted = unix_millis + tz_offset_ms;
    let days = adjusted.div_euclid(86_400_000);
    let rem = adjusted.rem_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3_600_000;
    let minute = (rem % 3_600_000) / 60_000;
    let second = (rem % 60_000) / 1000;
    let millis = rem % 1000;
    let base = format!(
        "{year:04}-{}-{} {}:{}:{}",
        pad2(month),
        pad2(day),
        pad2(hour),
        pad2(minute),
        pad2(second)
    );
    if with_millis {
        format!("{base}.{}", pad3(millis))
    } else {
        base
    }
}

/// Unix 毫秒 + 纳秒余数 -> 带 9 位小数秒的标准时间文本。
pub fn format_unix_nanos(unix_millis: i64, nanos_within_second: i64, tz_offset_ms: i64) -> String {
    let base = format_unix_millis(unix_millis, tz_offset_ms, true);
    let seconds_part = &base[..base.len() - 4];
    format!("{seconds_part}.{:09}", nanos_within_second)
}

/// 当前时刻的四种表示：stdSec / unixSec / stdMs / unixMs。
pub fn get_now_values(tz_offset_ms: i64, now_millis: i64) -> Vec<(&'static str, String)> {
    vec![
        ("stdSec", format_unix_millis(now_millis, tz_offset_ms, false)),
        ("unixSec", (now_millis / 1000).to_string()),
        ("stdMs", format_unix_millis(now_millis, tz_offset_ms, true)),
        ("unixMs", now_millis.to_string()),
    ]
}

// ===================== 日期计算 =====================

/// 解析为 (年, 月, 日)，支持 `YYYY-MM-DD`、`YYYY/MM/DD`、`YYYY.MM.DD` 与带时间的 ISO 文本。
pub fn parse_date_parts(text: &str) -> Result<(i64, i64, i64), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("日期不能为空".to_string());
    }
    let date_part = trimmed.split(['T', ' ']).next().unwrap_or(trimmed);
    let normalized = date_part.replace(['/', '.'], "-");
    let parts: Vec<&str> = normalized.split('-').collect();
    if parts.len() != 3 {
        return Err(format!("无法解析日期：{text}"));
    }
    let year: i64 = parts[0].parse().map_err(|_| format!("无法解析日期：{text}"))?;
    let month: i64 = parts[1].parse().map_err(|_| format!("无法解析日期：{text}"))?;
    let day: i64 = parts[2].parse().map_err(|_| format!("无法解析日期：{text}"))?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(format!("无法解析日期：{text}"));
    }
    Ok((year, month, day))
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        2 => if is_leap_year(year) { 29 } else { 28 },
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// 日期差结果。
pub struct DateDiff {
    pub years: i64,
    pub months: i64,
    pub days: i64,
    pub total_days: i64,
    pub weeks: i64,
}

/// 计算两个日期之间的差值（含年月日拆分与总天数）。
pub fn date_difference(start: (i64, i64, i64), end: (i64, i64, i64)) -> DateDiff {
    let start_days = days_from_civil(start.0, start.1, start.2);
    let end_days = days_from_civil(end.0, end.1, end.2);
    let (start, end, start_days, end_days) = if start_days <= end_days {
        (start, end, start_days, end_days)
    } else {
        (end, start, end_days, start_days)
    };
    let total_days = end_days - start_days;
    // 先找不晚于结束日的最后一个周年月日。短月取月末，避免借月后出现负天数。
    let mut months = (end.0 - start.0) * 12 + end.1 - start.1;
    let (year, month) = if end.2 < start.2.min(days_in_month(end.0, end.1)) {
        months -= 1;
        if end.1 == 1 { (end.0 - 1, 12) } else { (end.0, end.1 - 1) }
    } else {
        (end.0, end.1)
    };
    let anchor = days_from_civil(year, month, start.2.min(days_in_month(year, month)));
    DateDiff {
        years: months / 12,
        months: months % 12,
        days: end_days - anchor,
        total_days,
        weeks: total_days / 7,
    }
}

/// 日期加减：单位为 `day` / `week` / `month` / `year`，月与年溢出按 JS `setMonth` 语义顺延。
pub fn date_add(
    base: (i64, i64, i64),
    value: i64,
    unit: &str,
) -> Result<(i64, i64, i64), String> {
    let (year, month, day) = base;
    let days = match unit {
        "days" | "day" => days_from_civil(year, month, day) + value,
        "weeks" | "week" => days_from_civil(year, month, day) + value * 7,
        "months" | "month" => {
            let total_months = (year * 12 + (month - 1)) + value;
            let new_year = total_months.div_euclid(12);
            let new_month = total_months.rem_euclid(12) + 1;
            days_from_civil(new_year, new_month, 1) + (day - 1)
        }
        "years" | "year" => days_from_civil(year + value, month, 1) + (day - 1),
        other => return Err(format!("不支持的单位：{other}")),
    };
    Ok(civil_from_days(days))
}

const WEEKDAYS_EN: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const WEEKDAYS_CN: [&str; 7] = [
    "星期日", "星期一", "星期二", "星期三", "星期四", "星期五", "星期六",
];

/// 星期几（0 为周日），返回 (下标, 中文, 英文, 是否周末)。
pub fn weekday_of(date: (i64, i64, i64)) -> (i64, &'static str, &'static str, bool) {
    let days = days_from_civil(date.0, date.1, date.2);
    // 1970-01-01 是星期四
    let index = (days + 4).rem_euclid(7);
    (
        index,
        WEEKDAYS_CN[index as usize],
        WEEKDAYS_EN[index as usize],
        index == 0 || index == 6,
    )
}

/// ISO 周数与月内周数。
pub fn week_number(date: (i64, i64, i64)) -> (i64, i64, i64) {
    let days = days_from_civil(date.0, date.1, date.2);
    let weekday = (days + 4).rem_euclid(7); // 0=周日
    let shifted = days + 3 - (weekday + 6).rem_euclid(7);
    let (iso_year, iso_month, iso_day) = civil_from_days(shifted);
    let week1_days = days_from_civil(iso_year, 1, 4);
    let week1_weekday = (week1_days + 4).rem_euclid(7);
    let numerator = (shifted - week1_days) - 3 + (week1_weekday + 6).rem_euclid(7);
    // JS 原式为 1 + Math.round((numerator / 7))，分子恒为整数，四舍五入即 (numerator + 3) / 7 向下取整
    let iso_week = 1 + (numerator + 3).div_euclid(7);
    let first_day = days_from_civil(date.0, date.1, 1);
    let first_weekday = (first_day + 4).rem_euclid(7);
    let week_of_month = ((date.2 + first_weekday) as f64 / 7.0).ceil() as i64;
    let _ = (iso_month, iso_day);
    (iso_week, week_of_month, iso_year)
}

/// 年龄描述与总天数。
pub fn calculate_age(
    birth: (i64, i64, i64),
    reference: (i64, i64, i64),
) -> Result<(String, i64), String> {
    if days_from_civil(birth.0, birth.1, birth.2) > days_from_civil(reference.0, reference.1, reference.2)
    {
        return Err("出生日期不能晚于参考日期".to_string());
    }
    let diff = date_difference(birth, reference);
    Ok((
        format!(
            "{}岁{}个月{}天",
            diff.years, diff.months, diff.days
        ),
        diff.total_days,
    ))
}

/// 日期附加信息：闰年、本月天数、距月末 / 年末天数。
pub fn date_info(date: (i64, i64, i64)) -> (bool, i64, i64, i64, i64) {
    let leap = is_leap_year(date.0);
    let month_days = days_in_month(date.0, date.1);
    let remaining_in_month = month_days - date.2;
    let days_in_year = if leap { 366 } else { 365 };
    let day_of_year = days_from_civil(date.0, date.1, date.2)
        - days_from_civil(date.0, 1, 1);
    (
        leap,
        month_days,
        remaining_in_month,
        days_in_year,
        days_in_year - day_of_year - 1,
    )
}

// ===================== Cron 解析 =====================

/// 解析 5 段 Cron 表达式为可读说明。
pub fn describe_cron(expression: &str) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = expression.split_whitespace().collect();
    if parts.len() != 5 {
        return Err("Cron 暂支持 5 段格式：分 时 日 月 周".to_string());
    }
    let explain = |value: &str, label: &str| -> String {
        if value == "*" {
            return format!("{label}: 每一单位");
        }
        if let Some((_, step)) = value.split_once('/') {
            return format!("{label}: 每 {step} 单位");
        }
        if value.contains(',') {
            return format!("{label}: {}", value.replace(',', "、"));
        }
        if value.contains('-') {
            return format!("{label}: {}", value.replace('-', " 到 "));
        }
        format!("{label}: {value}")
    };
    let mut lines = vec!["Cron 解析:".to_string()];
    lines.push(explain(parts[0], "分钟"));
    lines.push(explain(parts[1], "小时"));
    lines.push(explain(parts[2], "日期"));
    lines.push(explain(parts[3], "月份"));
    lines.push(explain(parts[4], "星期"));
    Ok(lines)
}

// ===================== 界面 =====================

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "time" => ui_time(ui, state),
        "datecalc" => ui_datecalc(ui, state),
        "cron" => ui_cron(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "time" => state.time.snapshot(),
        "datecalc" => state.datecalc.snapshot(),
        "cron" => state.cron.snapshot(),
        _ => Snapshot::default(),
    }
}

fn ui_time(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.time;
    ui_kit::page(ui, "时间戳转换", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.mode,
                &[
                    (0usize, "自动识别"),
                    (1, "Unix 秒"),
                    (2, "Unix 毫秒"),
                    (3, "Unix 纳秒"),
                    (4, "标准时间"),
                ],
            );
            ui.select(&mut st.tz, &[(0usize, "UTC"), (1, "UTC+8")]);
            if ui.button("转换").primary().clicked() {
                let tz = st.tz_offset_ms();
                let parsed = parse_time_input(&st.input, st.mode, tz);
                match (parsed.unix_millis, parsed.error) {
                    (Some(millis), _) => {
                        let std_sec = format_unix_millis(millis, tz, false);
                        let std_ms = format_unix_millis(millis, tz, true);
                        let std_nano =
                            format_unix_nanos(millis, parsed.nanos_within_second, tz);
                        let output = format!(
                            "标准时间(秒): {std_sec}\n标准时间(毫秒): {std_ms}\n标准时间(纳秒): {std_nano}\nUnix 秒: {}\nUnix 毫秒: {millis}\nUnix 纳秒: {}",
                            millis.div_euclid(1000),
                            millis as i128 * 1_000_000 + (parsed.nanos_within_second % 1_000_000) as i128
                        );
                        st.output = output;
                        st.extra = parsed.label;
                        st.error = None;
                    }
                    (None, Some(error)) => {
                        st.output.clear();
                        st.extra.clear();
                        st.error = Some(error);
                    }
                    (None, None) => {
                        st.output.clear();
                        st.extra = parsed.label;
                        st.error = None;
                    }
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_line(
            ui,
            "输入",
            &mut st.input,
            "1700000000 或 2026-04-23 12:00:00",
        );
        ui_kit::output_block(ui, "结果", &mut st.output, 7);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);

        let now = now_unix_millis();
        let now_values = get_now_values(st.tz_offset_ms(), now);
        ui_row_now(ui, &now_values);
    });
}

fn ui_row_now(ui: &mut Ui<'_>, values: &[(&'static str, String)]) {
    ui.collapsible("当前时间").children(|ui| {
        ui.column().w_fill().gap(4).children(|ui| {
            for (name, value) in values {
                ui.text(format!("{name}: {value}")).mono().text_sm();
            }
        });
        if ui.button("复制当前时间").small().clicked() {
            let joined = values
                .iter()
                .map(|(name, value)| format!("{name}: {value}"))
                .collect::<Vec<_>>()
                .join("\n");
            ui.copy_text(joined);
        }
    });
}

fn split_two(input: &str) -> Result<(&str, &str), String> {
    let lines: Vec<&str> = split_lines(input)
        .into_iter()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() < 2 {
        return Err("需要两行输入：第一行日期，第二行日期或数值".to_string());
    }
    Ok((lines[0], lines[1]))
}

fn ui_datecalc(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.datecalc;
    ui_kit::page(ui, "日期计算", |ui| {
        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
            ui.select(
                &mut st.choice,
                &[
                    (0usize, "两日期相差天数"),
                    (1, "日期加减（天）"),
                    (2, "日期加减（周）"),
                    (3, "日期加减（月）"),
                    (4, "日期加减（年）"),
                    (5, "星期与周数"),
                    (6, "年龄"),
                    (7, "日期信息"),
                ],
            );
            if ui.button("计算").primary().clicked() {
                let result: Result<(String, String), String> = match st.choice {
                    0 => split_two(&st.input).and_then(|(left, right)| {
                        let start = parse_date_parts(left)?;
                        let end = parse_date_parts(right)?;
                        let diff = date_difference(start, end);
                        Ok((
                            format!(
                                "相差天数：{} 天\n详细差值：{} 年 {} 个月 {} 天\n约：{} 年 / {} 个月 / {} 周",
                                diff.total_days,
                                diff.years,
                                diff.months,
                                diff.days,
                                diff.total_days / 365,
                                diff.total_days / 30,
                                diff.weeks
                            ),
                            String::new(),
                        ))
                    }),
                    1..=4 => split_two(&st.input).and_then(|(date_text, value_text)| {
                        let base = parse_date_parts(date_text)?;
                        let value: i64 = value_text
                            .trim()
                            .parse()
                            .map_err(|_| "第二行必须是整数数值".to_string())?;
                        let unit = ["days", "weeks", "months", "years"][st.choice - 1];
                        let result = date_add(base, value, unit)?;
                        let weekday = weekday_of(result);
                        Ok((
                            format!(
                                "结果日期：{:04}-{:02}-{:02}\n星期：{}",
                                result.0, result.1, result.2, weekday.1
                            ),
                            String::new(),
                        ))
                    }),
                    5 => parse_date_parts(&st.input).map(|date| {
                        let weekday = weekday_of(date);
                        let (iso_week, week_of_month, iso_year) = week_number(date);
                        (
                            format!(
                                "星期：{}（{}）\nISO 周数：{iso_year} 年第 {iso_week} 周\n月内周数：第 {week_of_month} 周",
                                weekday.1, weekday.2
                            ),
                            String::new(),
                        )
                    }),
                    6 => (|| -> Result<(String, String), String> {
                        let lines: Vec<&str> = split_lines(&st.input)
                            .into_iter()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .collect();
                        if lines.is_empty() {
                            return Err("请输入出生日期".to_string());
                        }
                        let birth = parse_date_parts(lines[0])?;
                        let reference = if lines.len() >= 2 {
                            parse_date_parts(lines[1])?
                        } else {
                            let now = now_unix_millis();
                            let days = now.div_euclid(86_400_000);
                            civil_from_days(days)
                        };
                        calculate_age(birth, reference).map(|(description, total_days)| {
                            (
                                format!(
                                    "年龄：{description}\n总天数：{total_days} 天\n约：{} 岁",
                                    total_days / 365
                                ),
                                String::new(),
                            )
                        })
                    })(),
                    _ => parse_date_parts(&st.input).map(|date| {
                        let (leap, month_days, remaining_month, year_days, remaining_year) =
                            date_info(date);
                        (
                            format!(
                                "是否闰年：{}\n本月天数：{month_days}\n距月末：{remaining_month} 天\n本年天数：{year_days}\n距年末：{remaining_year} 天",
                                if leap { "是" } else { "否" }
                            ),
                            String::new(),
                        )
                    }),
                };
                match result {
                    Ok((output, extra)) => {
                        st.output = output;
                        st.extra = extra;
                        st.error = None;
                    }
                    Err(error) => {
                        st.output.clear();
                        st.extra.clear();
                        st.error = Some(error);
                    }
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(
            ui,
            "输入（模式 0/1/2/3/4/6 需要两行）",
            &mut st.input,
            "2026-04-23\n30",
            3,
        );
        ui_kit::output_block(ui, "结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_cron(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.cron;
    ui_kit::page(ui, "Cron 解析", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("解析").primary().clicked() {
                match describe_cron(&st.input) {
                    Ok(lines) => st.done(lines.join("\n"), ""),
                    Err(error) => st.fail(error),
                }
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_line(ui, "5 段 Cron 表达式", &mut st.input, "*/5 9-18 * * 1-5");
        ui_kit::output_block(ui, "解析结果", &mut st.output, 6);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_time_input_types() {
        assert_eq!(detect_time_input_type("1700000000").0, "unix_s");
        assert_eq!(detect_time_input_type("1700000000000").0, "unix_ms");
        assert_eq!(detect_time_input_type("1700000000000000000").0, "unix_ns");
        assert_eq!(detect_time_input_type("2026-04-23 12:00:00").0, "datetime");
        assert_eq!(detect_time_input_type("").0, "auto");
    }

    #[test]
    fn parse_and_format_roundtrip() {
        let parsed = parse_time_input("2026-04-23 12:00:00.500", 4, 0);
        let millis = parsed.unix_millis.unwrap();
        assert_eq!(parsed.nanos_within_second, 500_000_000);
        assert_eq!(format_unix_millis(millis, 0, true), "2026-04-23 12:00:00.500");
        assert_eq!(
            format_unix_millis(millis, 8 * 3_600_000, false),
            "2026-04-23 20:00:00"
        );
        assert_eq!(
            format_unix_nanos(millis, 500_000_000, 0),
            "2026-04-23 12:00:00.500000000"
        );
    }

    #[test]
    fn unix_seconds_and_millis() {
        let seconds = parse_time_input("1700000000", 1, 0);
        assert_eq!(seconds.unix_millis, Some(1_700_000_000_000));
        let ms = parse_time_input("1700000000500", 2, 0);
        assert_eq!(ms.unix_millis, Some(1_700_000_000_500));
        assert_eq!(ms.nanos_within_second, 500_000_000);
        let ns = parse_time_input("1700000000500000000", 3, 0);
        assert_eq!(ns.unix_millis, Some(1_700_000_000_500));
        assert_eq!(ns.nanos_within_second, 500_000_000);
    }

    #[test]
    fn bad_datetime_reports_error() {
        let parsed = parse_time_input("2026-04-23", 4, 0);
        assert!(parsed.unix_millis.is_none());
        assert!(parsed.error.is_some());
    }

    #[test]
    fn now_values_shape() {
        let values = get_now_values(0, 1_700_000_000_000);
        assert_eq!(values[1].1, "1700000000");
        assert_eq!(values[3].1, "1700000000000");
        assert_eq!(values[2].1, "2023-11-14 22:13:20.000");
    }

    #[test]
    fn date_difference_clamps_short_months() {
        let diff = date_difference((2024, 1, 31), (2024, 3, 1));
        assert_eq!(diff.total_days, 30);
        assert_eq!((diff.years, diff.months, diff.days), (0, 1, 1));
        let leap = date_difference((2024, 2, 29), (2025, 2, 28));
        assert_eq!((leap.years, leap.months, leap.days), (1, 0, 0));
        let january = date_difference((2023, 12, 31), (2024, 1, 1));
        assert_eq!((january.years, january.months, january.days), (0, 0, 1));
        let plain = date_difference((2024, 1, 1), (2024, 3, 15));
        assert_eq!((plain.years, plain.months, plain.days), (0, 2, 14));
        let reversed = date_difference((2024, 3, 1), (2024, 1, 31));
        assert_eq!(reversed.total_days, 30);
    }

    #[test]
    fn date_add_units_and_overflow() {
        assert_eq!(date_add((2026, 4, 23), 10, "days").unwrap(), (2026, 5, 3));
        assert_eq!(date_add((2026, 4, 23), 2, "weeks").unwrap(), (2026, 5, 7));
        assert_eq!(date_add((2026, 4, 23), 1, "months").unwrap(), (2026, 5, 23));
        assert_eq!(date_add((2026, 12, 31), 1, "months").unwrap(), (2027, 1, 31));
        assert_eq!(date_add((2024, 2, 29), 1, "years").unwrap(), (2025, 3, 1));
        assert!(date_add((2026, 4, 23), 1, "hour").is_err());
    }

    #[test]
    fn weekday_and_week_number() {
        let (index, cn, en, weekend) = weekday_of((2026, 4, 23));
        assert_eq!(index, 4);
        assert_eq!(cn, "星期四");
        assert_eq!(en, "Thursday");
        assert!(!weekend);
        let (iso_week, week_of_month, iso_year) = week_number((2026, 1, 1));
        assert_eq!(iso_year, 2026);
        assert_eq!(iso_week, 1);
        assert_eq!(week_of_month, 1);
    }

    #[test]
    fn age_and_date_info() {
        let (description, total_days) = calculate_age((2000, 1, 1), (2026, 4, 23)).unwrap();
        assert_eq!(description, "26岁3个月22天");
        assert_eq!(total_days, 9609);
        assert!(calculate_age((2026, 4, 23), (2000, 1, 1)).is_err());
        let (leap, month_days, remaining_month, year_days, remaining_year) =
            date_info((2024, 2, 1));
        assert!(leap);
        assert_eq!(month_days, 29);
        assert_eq!(remaining_month, 28);
        assert_eq!(year_days, 366);
        assert_eq!(remaining_year, 334);
    }

    #[test]
    fn cron_description() {
        let lines = describe_cron("*/5 9-18 * * 1-5").unwrap();
        assert_eq!(lines[1], "分钟: 每 5 单位");
        assert_eq!(lines[2], "小时: 9 到 18");
        assert_eq!(lines[3], "日期: 每一单位");
        assert_eq!(lines[5], "星期: 1 到 5");
        assert!(describe_cron("* * * *").is_err());
        assert_eq!(describe_cron("1,2 * * * *").unwrap()[1], "分钟: 1、2");
    }
}
