//! 狗狗百宝箱工具台：全部工具算法、CPUI 界面与测试。
//!
//! - [`TOOLS`]：工具目录，三元组为 `(key, 中文名称, 类别)`；
//! - [`Workbench`]：工具台全部状态，宿主持有一份并跨帧复用；
//! - [`Workbench::ui`]：只负责渲染指定工具的主体，父级提供宽度最小约 760、
//!   高度自适应的纵向滚动容器与导航 / 收藏 / 最近使用；
//! - [`Workbench::review`]：非敏感工具生成 AI 复核草稿，敏感工具返回 `None`。
//!
//! 模块划分：`util`（通用编解码与日期换算）、`ui_kit`（公共控件）、
//! 以及按类别拆分的 `basic_tools` / `format_tools` / `text_tools` / `time_tools` /
//! `net_tools` / `crypto_tools` / `media_tools` / `command_tools` / `curl_tool` /
//! `safety_tools`。

mod basic_tools;
mod command_tools;
mod crypto_tools;
mod curl_tool;
mod daily_tools;
mod format_tools;
mod media_tools;
mod net_tools;
mod safety_tools;
mod text_tools;
mod time_tools;
mod translate_tools;
mod ui_kit;
mod util;

use cpui::Ui;

use ui_kit::Snapshot;

/// 工具目录入口：`(key, 中文名称, 类别)`。
///
/// 前 43 项与参考实现 `catalog.ts` 的 `toolCatalog` 一一对应且顺序一致；
/// `curl`、`excel` 补齐 Python 版独有工具，末尾为日常效率工具。
pub const TOOLS: &[(&str, &str, &str)] = &[
    ("base64", "Base64 编解码", "编码与格式转换"),
    ("url", "URL 编解码", "编码与格式转换"),
    ("uuid", "UUID 生成", "时间、数据生成与 DevOps"),
    ("hash", "Hash 摘要", "安全与加密"),
    ("time", "时间戳转换", "时间、数据生成与 DevOps"),
    ("json", "JSON 工具", "编码与格式转换"),
    ("text", "文本处理", "文本与内容处理"),
    ("unicode", "Unicode 转义", "编码与格式转换"),
    ("radix", "进制转换", "编码与格式转换"),
    ("naming", "命名风格转换", "文本与内容处理"),
    ("jwt", "JWT 解析与签发", "安全与加密"),
    ("hmac", "HMAC 计算", "安全与加密"),
    ("html-entity", "HTML 实体编解码", "编码与格式转换"),
    ("charcount", "字符统计", "文本与内容处理"),
    ("text-sort", "文本排序", "文本与内容处理"),
    ("mask", "数据脱敏", "安全与加密"),
    ("regex", "正则测试", "文本与内容处理"),
    ("sql", "SQL 工具", "时间、数据生成与 DevOps"),
    ("csv", "CSV 互转", "编码与格式转换"),
    ("markdown", "Markdown 预览", "编码与格式转换"),
    ("color", "颜色转换", "编码与格式转换"),
    ("cron", "Cron 解析", "时间、数据生成与 DevOps"),
    ("password", "随机密码", "安全与加密"),
    ("json-schema", "JSON Schema 推断", "编码与格式转换"),
    ("jsonpath", "JSONPath 查询", "编码与格式转换"),
    ("toml", "TOML 解析", "编码与格式转换"),
    ("ua", "User Agent 解析", "网络、协议与接口"),
    ("ip", "IP 检查", "网络、协议与接口"),
    ("b64hex", "Base64 / Hex 互转", "编码与格式转换"),
    ("datecalc", "日期计算", "时间、数据生成与 DevOps"),
    ("data-convert", "JSON 与键值对互转", "编码与格式转换"),
    ("qrcode", "二维码生成", "网络、协议与接口"),
    ("img-base64", "图片 Base64", "编码与格式转换"),
    ("rsa", "RSA 加解密", "安全与加密"),
    ("websocket", "WebSocket 测试", "网络、协议与接口"),
    ("mock", "Mock 数据", "时间、数据生成与 DevOps"),
    ("diff", "文本对比", "文本与内容处理"),
    ("crypto", "对称加解密", "安全与加密"),
    ("git", "Git 命令生成器", "时间、数据生成与 DevOps"),
    ("docker", "Docker 命令生成器", "时间、数据生成与 DevOps"),
    ("docker-service", "Docker Service 命令生成器", "时间、数据生成与 DevOps"),
    ("docker-swarm", "Docker Swarm 命令生成器", "时间、数据生成与 DevOps"),
    ("nginx", "Nginx 配置生成器", "网络、协议与接口"),
    ("curl", "cURL 解析与代码生成", "网络、协议与接口"),
    ("excel", "表格 / Excel 互转", "编码与格式转换"),
    ("translate", "翻译与划词翻译", "日常效率"),
    ("timer", "倒计时", "日常效率"),
    ("calculator", "计算器", "日常效率"),
    ("mcp-config", "MCP 配置校验与转换", "安全与加密"),
    ("skill-check", "技能包安全检查", "安全与加密"),
];

/// 敏感工具：`review()` 必须返回 `None`，不把密钥 / 密文 / 敏感数据 / 凭据交给 AI 复核草稿。
///
/// - `mask`：脱敏前后的敏感信息；
/// - `jwt`、`hmac`、`crypto`、`rsa`：密钥、密文与签名材料；
/// - `password`：生成的口令；
/// - `curl`：命令行里的 Cookie、Authorization、`-u` 凭据；
/// - `websocket`：连接地址与收发报文。
const SENSITIVE_TOOLS: &[&str] = &[
    // 划词时未选中的原文不能经复核草稿带出。
    "translate",
    "mask",
    "jwt",
    "hmac",
    "crypto",
    "rsa",
    "password",
    "curl",
    "websocket",
];

/// 工具台全部状态。
#[derive(Default)]
pub struct Workbench {
    basic: basic_tools::State,
    format: format_tools::State,
    text: text_tools::State,
    time: time_tools::State,
    net: net_tools::State,
    crypto: crypto_tools::State,
    media: media_tools::State,
    command: command_tools::State,
    curl: curl_tool::State,
    daily: daily_tools::State,
    translate: translate_tools::State,
    safety: safety_tools::State,
}

impl Workbench {
    /// 渲染指定工具的主体。未知 `key` 时给出提示，不 panic。
    pub fn ui(&mut self, ui: &mut Ui<'_>, key: &str) {
        match key {
            "base64" | "url" | "uuid" | "naming" | "b64hex" | "html-entity" | "unicode"
            | "radix" | "data-convert" => basic_tools::ui(ui, &mut self.basic, key),
            "json" | "json-schema" | "jsonpath" | "toml" | "csv" | "markdown" | "sql"
            | "excel" => format_tools::ui(ui, &mut self.format, key),
            "text" | "text-sort" | "charcount" | "mask" | "regex" | "color" | "password"
            | "mock" | "diff" => text_tools::ui(ui, &mut self.text, key),
            "time" | "datecalc" | "cron" => time_tools::ui(ui, &mut self.time, key),
            "ua" | "ip" => net_tools::ui(ui, &mut self.net, key),
            "hash" | "hmac" | "jwt" | "crypto" | "rsa" => {
                crypto_tools::ui(ui, &mut self.crypto, key)
            }
            "qrcode" | "img-base64" | "websocket" => {
                media_tools::ui(ui, &mut self.media, key)
            }
            "git" | "docker" | "docker-service" | "docker-swarm" | "nginx" => {
                command_tools::ui(ui, &mut self.command, key)
            }
            "curl" => curl_tool::ui(ui, &mut self.curl),
            "calculator" | "timer" => daily_tools::ui(ui, &mut self.daily, key),
            "translate" => translate_tools::ui(ui, &mut self.translate, key),
            "mcp-config" | "skill-check" => {
                safety_tools::ui(ui, &mut self.safety, key)
            }
            _ => {
                ui.alert(format!("未实现的工具：{key}")).danger();
            }
        }
    }

    /// 入口和草稿共用同一份规则，不在渲染时复制工具输入。
    pub fn can_review(key: &str) -> bool {
        !SENSITIVE_TOOLS.contains(&key) && TOOLS.iter().any(|t| t.0 == key)
    }

    /// 非敏感工具生成 AI 复核草稿；敏感工具返回 `None`。
    pub fn review(&self, key: &str) -> Option<String> {
        if !Self::can_review(key) {
            return None;
        }
        let (name, category) = TOOLS
            .iter()
            .find(|(tool_key, _, _)| *tool_key == key)
            .map(|(_, name, category)| (*name, *category))
            .unwrap_or((key, "未分类"));
        let snapshot = self.snapshot(key);
        let mut draft = String::new();
        draft.push_str("你是工具台结果复核助手。请根据下面的工具输入与输出，检查：\n");
        draft.push_str("1. 输入是否被完整处理（无截断、无乱码）；\n");
        draft.push_str("2. 输出中的计算结果 / 生成文本是否正确、可直接使用；\n");
        draft.push_str("3. 是否存在明显的安全风险或误导性提示。\n\n");
        draft.push_str(&format!("工具：{name}（key = {key}，类别 = {category}）\n"));
        draft.push_str(&format!("输入：\n{}\n\n", clip(&snapshot.input)));
        draft.push_str(&format!("输出：\n{}\n\n", clip(&snapshot.output)));
        if !snapshot.extra.is_empty() {
            draft.push_str(&format!("附加信息：\n{}\n\n", clip(&snapshot.extra)));
        }
        draft.push_str("请用简体中文逐条给出结论，指出需要修正的字段与原因。");
        Some(draft)
    }

    /// 导出指定工具的输入 / 输出快照，供复核草稿使用。
    fn snapshot(&self, key: &str) -> Snapshot {
        match key {
            "base64" | "url" | "uuid" | "naming" | "b64hex" | "html-entity" | "unicode"
            | "radix" | "data-convert" => basic_tools::snapshot(&self.basic, key),
            "json" | "json-schema" | "jsonpath" | "toml" | "csv" | "markdown" | "sql"
            | "excel" => format_tools::snapshot(&self.format, key),
            "text" | "text-sort" | "charcount" | "mask" | "regex" | "color" | "password"
            | "mock" | "diff" => text_tools::snapshot(&self.text, key),
            "time" | "datecalc" | "cron" => time_tools::snapshot(&self.time, key),
            "ua" | "ip" => net_tools::snapshot(&self.net, key),
            "hash" | "hmac" | "jwt" | "crypto" | "rsa" => {
                crypto_tools::snapshot(&self.crypto, key)
            }
            "qrcode" | "img-base64" | "websocket" => media_tools::snapshot(&self.media, key),
            "git" | "docker" | "docker-service" | "docker-swarm" | "nginx" => {
                command_tools::snapshot(&self.command, key)
            }
            "curl" => self.curl.snapshot(),
            "calculator" | "timer" => daily_tools::snapshot(&self.daily, key),
            "translate" => translate_tools::snapshot(&self.translate, key),
            "mcp-config" | "skill-check" => safety_tools::snapshot(&self.safety, key),
            _ => Snapshot::default(),
        }
    }

    /// 宿主只在用户触发快捷键后传入选区。取词失败时显示错误，不重发旧原文。
    pub fn translate_selection(&mut self, selection: Result<String, String>, waker: cpui::Waker) {
        self.translate.external(selection, waker);
    }
}

/// 草稿里的长文本只保留前后各一段，避免把复核请求撑爆。
fn clip(text: &str) -> String {
    const LIMIT: usize = 2000;
    if text.chars().count() <= LIMIT {
        return text.to_string();
    }
    let head: String = text.chars().take(LIMIT / 2).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(LIMIT / 2)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{head}\n…（中间已省略）…\n{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_catalog_has_43_reference_keys_plus_two_python_only() {
        assert_eq!(TOOLS.len(), 50);
        for key in [
            "base64",
            "url",
            "uuid",
            "hash",
            "time",
            "json",
            "text",
            "unicode",
            "radix",
            "naming",
            "jwt",
            "hmac",
            "html-entity",
            "charcount",
            "text-sort",
            "mask",
            "regex",
            "sql",
            "csv",
            "markdown",
            "color",
            "cron",
            "password",
            "json-schema",
            "jsonpath",
            "toml",
            "ua",
            "ip",
            "b64hex",
            "datecalc",
            "data-convert",
            "qrcode",
            "img-base64",
            "rsa",
            "websocket",
            "mock",
            "diff",
            "crypto",
            "git",
            "docker",
            "docker-service",
            "docker-swarm",
            "nginx",
        ] {
            assert!(TOOLS.iter().any(|(tool_key, _, _)| *tool_key == key), "缺少 {key}");
        }
        assert!(TOOLS.iter().any(|(key, _, _)| *key == "curl"));
        assert!(TOOLS.iter().any(|(key, _, _)| *key == "excel"));
        assert!(TOOLS.iter().any(|(key, _, _)| *key == "mcp-config"));
        assert!(TOOLS.iter().any(|(key, _, _)| *key == "skill-check"));
        // key 不重复
        let mut keys: Vec<&str> = TOOLS.iter().map(|(key, _, _)| *key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), TOOLS.len());
    }

    #[test]
    fn sensitive_tools_review_returns_none() {
        let workbench = Workbench::default();
        for key in [
            "mask",
            "jwt",
            "hmac",
            "crypto",
            "rsa",
            "password",
            "curl",
            "websocket",
        ] {
            assert!(workbench.review(key).is_none(), "{key} 是敏感工具，不应生成草稿");
        }
        for key in ["base64", "json", "git", "nginx", "excel"] {
            let draft = workbench.review(key).expect("非敏感工具应返回草稿");
            assert!(draft.contains("工具："));
            assert!(draft.contains(key));
        }
    }

    #[test]
    fn sensitive_tools_list_covers_every_credential_bearing_tool() {
        // 生成口令、携带凭据的命令和实时报文都不进入复核草稿
        for key in ["password", "curl", "websocket"] {
            assert!(SENSITIVE_TOOLS.contains(&key), "{key} 必须在 SENSITIVE_TOOLS 中");
            assert!(TOOLS.iter().any(|(tool_key, _, _)| *tool_key == key));
        }
    }

    #[test]
    fn review_draft_includes_snapshot_and_clips_long_text() {
        let mut workbench = Workbench::default();
        workbench.basic.base64.input = "hello".repeat(1000);
        workbench.basic.base64.output = "aGVsbG8=".to_string();
        let draft = workbench.review("base64").unwrap();
        assert!(draft.contains("…（中间已省略）…"));
        assert!(draft.contains("aGVsbG8="));
        assert!(draft.contains("类别 = 编码与格式转换"));
    }

    #[test]
    fn every_tool_has_chinese_name_and_category() {
        for (key, name, category) in TOOLS {
            assert!(!key.is_empty());
            assert!(
                name.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
                "{key} 的名称应为中文：{name}"
            );
            assert!(!category.is_empty());
        }
    }
}
