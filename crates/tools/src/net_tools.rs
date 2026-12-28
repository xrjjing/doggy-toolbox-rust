//! 网络信息类工具：User Agent 解析与 IPv4 / CIDR 检查。
//! 语义对齐参考实现 `core-legacy.ts` 的 `inspectUserAgent` / `inspectIpv4`。

use cpui::Ui;
use regex::Regex;

use crate::ui_kit::{self, Snapshot, TextState};

#[derive(Default)]
pub struct State {
    pub ua: TextState,
    pub ip: TextState,
}

/// 识别 UA 中的浏览器、系统、移动端与渲染引擎线索。
pub fn inspect_user_agent(input: &str) -> Vec<(&'static str, String)> {
    let ua = input;
    let browser = [
        r"Edg/([\d.]+)",
        r"Chrome/([\d.]+)",
        r"Firefox/([\d.]+)",
        r"Version/([\d.]+).*Safari",
    ]
    .iter()
    .find_map(|pattern| {
        Regex::new(pattern)
            .expect("固定正则")
            .find(ua)
            .map(|m| m.as_str().to_string())
    })
    .unwrap_or_else(|| "unknown".to_string());

    let os = if ua.contains("Windows NT") {
        "Windows"
    } else if ua.contains("Mac OS X") {
        "macOS"
    } else if ua.contains("Android") {
        "Android"
    } else if ua.contains("iPhone") || ua.contains("iPad") {
        "iOS"
    } else if ua.contains("Linux") {
        "Linux"
    } else {
        "unknown"
    };

    let mobile = Regex::new(r"Mobile|Android|iPhone|iPad")
        .expect("固定正则")
        .is_match(ua);

    let engine = if ua.contains("AppleWebKit") {
        "WebKit/Blink"
    } else if ua.contains("Gecko") {
        "Gecko"
    } else {
        "unknown"
    };

    vec![
        ("browser", browser),
        ("os", os.to_string()),
        ("mobile", if mobile { "yes" } else { "no" }.to_string()),
        ("engine", engine.to_string()),
    ]
}

/// IPv4 / CIDR 基础检查，输出整数、十六进制和内网判断。
pub fn inspect_ipv4(input: &str) -> Result<Vec<(&'static str, String)>, String> {
    let value = input.trim();
    let pattern =
        Regex::new(r"^(\d{1,3}(?:\.\d{1,3}){3})(?:/(\d{1,2}))?$").expect("固定正则");
    let caps = pattern
        .captures(value)
        .ok_or_else(|| "暂支持 IPv4 或 CIDR，例如 192.168.1.10/24".to_string())?;
    let octet_text = &caps[1];
    let mut octets = Vec::with_capacity(4);
    for part in octet_text.split('.') {
        let octet: i64 = part
            .parse()
            .map_err(|_| "IPv4 每段必须在 0-255".to_string())?;
        if !(0..=255).contains(&octet) {
            return Err("IPv4 每段必须在 0-255".to_string());
        }
        octets.push(octet);
    }
    let cidr: i64 = match caps.get(2) {
        Some(text) => text
            .as_str()
            .parse()
            .map_err(|_| "CIDR 必须在 0-32".to_string())?,
        None => 32,
    };
    if !(0..=32).contains(&cidr) {
        return Err("CIDR 必须在 0-32".to_string());
    }
    let numeric: u32 = ((octets[0] as u32) << 24)
        | ((octets[1] as u32) << 16)
        | ((octets[2] as u32) << 8)
        | octets[3] as u32;
    let private_range = octets[0] == 10
        || (octets[0] == 172 && (16..=31).contains(&octets[1]))
        || (octets[0] == 192 && octets[1] == 168);
    Ok(vec![
        ("ip", octet_text.to_string()),
        ("cidr", cidr.to_string()),
        ("integer", numeric.to_string()),
        ("hex", format!("0x{numeric:08X}")),
        ("private", if private_range { "yes" } else { "no" }.to_string()),
    ])
}

pub fn ui(ui: &mut Ui<'_>, state: &mut State, key: &str) {
    match key {
        "ua" => ui_ua(ui, state),
        "ip" => ui_ip(ui, state),
        _ => {}
    }
}

pub fn snapshot(state: &State, key: &str) -> Snapshot {
    match key {
        "ua" => state.ua.snapshot(),
        "ip" => state.ip.snapshot(),
        _ => Snapshot::default(),
    }
}

fn ui_ua(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.ua;
    ui_kit::page(ui, "User Agent 解析", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("解析").primary().clicked() {
                let rows = inspect_user_agent(&st.input);
                let output = rows
                    .iter()
                    .map(|(name, value)| format!("{name}: {value}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                st.done(output, "");
            }
            ui_kit::copy_button(ui, "复制结果", &st.output.clone());
        });
        ui_kit::input_block(
            ui,
            "User Agent",
            &mut st.input,
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/120.0.0.0",
            3,
        );
        ui_kit::output_block(ui, "结果", &mut st.output, 5);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

fn ui_ip(ui: &mut Ui<'_>, state: &mut State) {
    let st = &mut state.ip;
    ui_kit::page(ui, "IP 检查", |ui| {
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            if ui.button("检查").primary().clicked() {
                match inspect_ipv4(&st.input) {
                    Ok(rows) => {
                        let output = rows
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
        ui_kit::input_line(ui, "IPv4 或 CIDR", &mut st.input, "192.168.1.10/24");
        ui_kit::output_block(ui, "结果", &mut st.output, 5);
        ui_kit::status(ui, st.error.as_deref(), &st.extra);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ua_detects_browser_and_os() {
        let rows = inspect_user_agent(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
        );
        let get = |name: &str| {
            rows.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
                .unwrap()
        };
        assert_eq!(get("browser"), "Chrome/120.0.0.0");
        assert_eq!(get("os"), "Windows");
        assert_eq!(get("mobile"), "no");
        assert_eq!(get("engine"), "WebKit/Blink");
    }

    #[test]
    fn ua_edge_wins_over_chrome_and_iphone_is_mobile() {
        let rows = inspect_user_agent(
            "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Mobile/15E148 Safari/604.1 Edg/120.0",
        );
        let browser = rows.iter().find(|(k, _)| *k == "browser").unwrap().1.clone();
        let mobile = rows.iter().find(|(k, _)| *k == "mobile").unwrap().1.clone();
        let os = rows.iter().find(|(k, _)| *k == "os").unwrap().1.clone();
        assert_eq!(browser, "Edg/120.0");
        assert_eq!(mobile, "yes");
        // 参考实现先判 `Mac OS X`，iPhone UA 里的 `like Mac OS X` 会命中 macOS
        assert_eq!(os, "macOS");
    }

    #[test]
    fn ip_inspect_outputs_integer_hex_private() {
        let rows = inspect_ipv4("192.168.1.10/24").unwrap();
        let get = |name: &str| {
            rows.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
                .unwrap()
        };
        assert_eq!(get("ip"), "192.168.1.10");
        assert_eq!(get("cidr"), "24");
        assert_eq!(get("integer"), "3232235786");
        assert_eq!(get("hex"), "0xC0A8010A");
        assert_eq!(get("private"), "yes");
        assert!(inspect_ipv4("256.1.1.1").is_err());
        assert!(inspect_ipv4("10.0.0.1/33").is_err());
        assert_eq!(inspect_ipv4("8.8.8.8").unwrap()[4].1, "no");
    }
}
