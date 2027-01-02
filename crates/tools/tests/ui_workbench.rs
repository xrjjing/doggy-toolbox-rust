//! 工具台界面驱动测试：用 cpui 的离屏渲染 + 无障碍动作逐项驱动 `Workbench::ui`。
//!
//! - 每一项工具都走真实 CPUI 管线：`Context::frame` + `Offscreen`；
//! - 通过 `Context::accessibility` 读取实际渲染出的控件与文本；
//! - 通过 `Context::accessibility_action`（SetValue / Click）写入输入、点击按钮、
//!   切换下拉项与复选框；
//! - 最后核对只读输出框或状态文本中的结果。
//!
//! 运行方式：
//! `cargo test -p doggy-tools -j 2 --test ui_workbench -- --nocapture`
//! 如设置 `DOGGY_UI_VERIFY_DIR`（相对仓库根或绝对路径），每个工具的渲染与
//! 交互结果会追加写入该目录下的 `ui-workbench.log`。
//!
//! 安全边界：不发外网（WebSocket 只连接本进程监听的 127.0.0.1 回环）、不执行生成
//! 的命令、不使用真实凭据；RSA 用例使用测试专用的合成密钥对。

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use cpui::accesskit::{Action, ActionData, ActionRequest, Node, NodeId, Role, Toggled, TreeId};
use cpui::{App, Color, Context, Offscreen, Theme, Ui};
use doggy_tools::{TOOLS, Workbench};

/// 测试专用的合成 RSA-2048 密钥对（由 openssl 临时生成，仅用于界面加解密往返）。
const TEST_RSA_PUBLIC_PEM: &str = concat!(
    "-----BEGIN PUBLIC KEY-----\n",
    "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAmc7AIp6BbgGKO73+z41J\n",
    "t3PA57mIPI5F5mBG19s9f+WcvuRZ+7VCDXkq6pGf+ID7lxaLQMXvTvC6IFiQ9YFo\n",
    "CHTkEDvjsKu2jbHsFGqXZivuOLu6jzr1YH+OFs8bc99/3tNeDI5uYXmX23saIREG\n",
    "mXsMUq1Z3h0Yb8s9VnuWr40K4pxn5BaS2DbU7I4W971vpjQY3xpwIRoMDmdj+Fh5\n",
    "fWj3Wu6bHg5fjqloa/MEBhtsOAS+/oqNMfYqIfGS0PqQA1MCP+FHsR5bW5PSjXMe\n",
    "Fv018JY/7KvuNvDjByAkt8iZqqUGGaUzn7xpDY2U6+mykfKpbG46A3oUpT1RfYC5\n",
    "FQIDAQAB\n",
    "-----END PUBLIC KEY-----",
);

const TEST_RSA_PRIVATE_PEM: &str = concat!(
    "-----BEGIN PRIVATE KEY-----\n",
    "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCZzsAinoFuAYo7\n",
    "vf7PjUm3c8DnuYg8jkXmYEbX2z1/5Zy+5Fn7tUINeSrqkZ/4gPuXFotAxe9O8Log\n",
    "WJD1gWgIdOQQO+Owq7aNsewUapdmK+44u7qPOvVgf44Wzxtz33/e014Mjm5heZfb\n",
    "exohEQaZewxSrVneHRhvyz1We5avjQrinGfkFpLYNtTsjhb3vW+mNBjfGnAhGgwO\n",
    "Z2P4WHl9aPda7pseDl+OqWhr8wQGG2w4BL7+io0x9ioh8ZLQ+pADUwI/4UexHltb\n",
    "k9KNcx4W/TXwlj/sq+428OMHICS3yJmqpQYZpTOfvGkNjZTr6bKR8qlsbjoDehSl\n",
    "PVF9gLkVAgMBAAECggEABdpmWWrqxgLs/cUHM2LPEVooVykqVBOd+VxklcZUGs/k\n",
    "HSeXfQqyzsxzo6WTDuPpryA+gGKH7tseWijEq3MXQGsiWrPMwGZodg/1SfmcdVjq\n",
    "oeITAWxe9iMkhx2uj8RLm3EzvQqWjMMR0lpm7ic1txWFrIfISbmVuntjhC0D2P5X\n",
    "8I0tV4sJ/i6VqIXCTtMzUXizj6MoPvCE+CuQt9e/VPCfHMb/tHX1HYORLmmoESWR\n",
    "h+gYVaM1mXWIirUHpKKdiSBorgwvAu/tkWCrCwtYkwXYSdFReATxDHRHL9U22qr4\n",
    "7iR6PhiyzGs9V5SNDD7EsqfGRsT3fkTztWHcoEBQAQKBgQDSmfSsMQyhFEWELQQ3\n",
    "bk+ZqjXpgcFGDvu0+FBhrgEWGV5R8VJjFtg7ne1lQR+slqjHH085EPHzkWLJBN3V\n",
    "YqA5/BiLGBAjNMCdXRMYM19PKIyNMbSNLOSFXHJEmcIxuAuT+1N584Zy9RB9llDy\n",
    "58GlqCjZJrMu5OuH9erQZ5weAQKBgQC69qD4L9FUy+PIUfjZ7xlyJKOLgZyDKGq3\n",
    "6eWlw58ewKIlk68OaMKap1/4SfGs9b8mR43gfVkJpgCYUAieQs3l9wQVLx5t3ZQX\n",
    "x0E/0lbF3FTPYBOoWOKamKotgT08tg5b/6YWqZ28psRfyFaj/MjnMtL0wjc385re\n",
    "j/Tj0dhDFQKBgCAW+WMrbiM1NYp4WYYgttxRRTm5XbvRGKVwmL7phpzZbLfLr6QN\n",
    "nREodT3SeIMRydHdgXLOlC9q3cSHi02yY3uyYAMBvaO/rAHOZtRvL3yeTxxMkJha\n",
    "WM/BUGAHlcGBq7H2v7d7Vec6VDLurpL0oVsejmrYLMFefE0ROaBbyTwBAoGAHiSB\n",
    "E0JyV19/294LZud7jMGHdIhy+VpcykX1dmIxlz2rZq+Gu6X8Kf7uJBOX2TDNnphO\n",
    "sXDEGCAhXG0a1pkipP7MM7YjC8d7htHjHS0GPGQncD+nK68Y6Z/PYALEIrOfYQm4\n",
    "d1LlUXL5mg+smEe7BDtXc4qUaHrn7xX6f3hni3kCgYEArbcMCFXXll5bit0NNo94\n",
    "00b95WqfyG8AEQc/IYaqTgaiE2sP2GkIG0rtkBfvQnniIIL39TElYfHbndXdhYYQ\n",
    "kKteLVYNwGBB0I1ZhEQNP/8Oh6pk/naEImKmyZ+1lHHJ0SvrjrkCpLQi3jL88FX3\n",
    "fChTTwdBEV5+L7o5HQmHMqc=\n",
    "-----END PRIVATE KEY-----",
);

/// 覆盖到的 48 个工具 key；与 `TOOLS` 对账，防止漏项。
const VERIFIED_UI_KEYS: &[&str] = &[
    "base64", "url", "uuid", "naming", "b64hex", "html-entity", "unicode", "radix",
    "data-convert", "json", "json-schema", "jsonpath", "toml", "csv", "markdown", "sql",
    "excel", "text", "text-sort", "charcount", "mask", "regex", "color", "password", "mock",
    "diff", "time", "datecalc", "cron", "ua", "ip", "hash", "hmac", "jwt", "crypto", "rsa",
    "qrcode", "img-base64", "websocket", "git", "docker", "docker-service", "docker-swarm",
    "nginx", "curl", "translate", "timer", "calculator", "mcp-config", "skill-check",
];

/// 把一个工具挂到 760 宽容器里，模拟宿主提供的最小宽度。
struct ToolApp {
    wb: Workbench,
    key: String,
}

impl App for ToolApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let key = self.key.clone();
        let wb = &mut self.wb;
        ui.column().w(760).p(16).gap(12).children(|ui| {
            wb.ui(ui, &key);
        });
    }
}

/// 无障碍树里一个节点的可读摘要。
#[derive(Clone, Debug)]
struct NodeInfo {
    id: NodeId,
    role: Role,
    label: Option<String>,
    value: Option<String>,
    placeholder: Option<String>,
    read_only: bool,
    toggled: Option<Toggled>,
    has_set_value: bool,
}

impl NodeInfo {
    fn from_node(id: NodeId, node: &Node) -> NodeInfo {
        NodeInfo {
            id,
            role: node.role(),
            label: node.label().map(str::to_string),
            value: node.value().map(str::to_string),
            placeholder: node.placeholder().map(str::to_string),
            read_only: node.is_read_only(),
            toggled: node.toggled(),
            has_set_value: node.supports_action(Action::SetValue),
        }
    }

    fn text(&self) -> String {
        match (&self.label, &self.value) {
            (Some(label), Some(value)) if label != value => format!("{label} | {value}"),
            (Some(label), _) => label.clone(),
            (None, Some(value)) => value.clone(),
            (None, None) => String::new(),
        }
    }

    fn is_editable_text(&self) -> bool {
        matches!(self.role, Role::TextInput | Role::MultilineTextInput) && !self.read_only
    }

    fn is_output_text(&self) -> bool {
        matches!(self.role, Role::TextInput | Role::MultilineTextInput) && self.read_only
    }

    fn input_spec(&self) -> Option<&str> {
        self.placeholder.as_deref().or(self.value.as_deref())
    }
}

/// 校验标准 UUID v4 文本：小写十六进制、版本位 4、变体位 8/9/a/b。
fn is_uuid_v4(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|&index| bytes[index] == b'-')
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes
            .iter()
            .enumerate()
            .all(|(index, &byte)| matches!(index, 8 | 13 | 18 | 23) || matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// CPUI 主题颜色转 0xRRGGBB，用于比对离屏渲染像素。
fn theme_rgb(color: Color) -> u32 {
    let channel = |value: f32| ((value * 255.0).round() as u32) & 0xff;
    (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b)
}

struct Harness {
    ctx: Context,
    target: Offscreen,
    app: ToolApp,
    /// 最近一帧交给系统的剪贴板文本（离屏运行不会真的写系统剪贴板），用于核对复制按钮。
    clipboard: Option<String>,
}

impl Harness {
    fn new(key: &str) -> Harness {
        Harness::with_theme(key, Theme::light())
    }

    /// 用指定主题创建工具界面，用于验证浅色 / 深色主题跟随。
    fn with_theme(key: &str, theme: Theme) -> Harness {
        // 离屏测试不等待真实时间：关闭动效，避免弹层淡出期间内部节点 ID 随动画帧变化。
        let mut theme = theme;
        theme.motion = 0.0;
        let mut harness = Harness {
            ctx: Context::new(theme),
            target: Offscreen::new(760.0, 1500.0, 1.0).expect("创建离屏目标"),
            app: ToolApp {
                wb: Workbench::default(),
                key: key.to_string(),
            },
            clipboard: None,
        };
        harness.frame();
        harness
    }

    fn frame(&mut self) {
        let output = self.ctx.frame(&mut self.target, &mut self.app);
        self.clipboard = output.clipboard;
    }

    /// 按无障碍树的子节点顺序列出所有节点，顺序与界面声明顺序一致。
    fn nodes(&self) -> Vec<NodeInfo> {
        let tree = self.ctx.accessibility();
        let lookup: HashMap<NodeId, &Node> = tree.nodes.iter().map(|(id, n)| (*id, n)).collect();
        let Some(root) = tree.tree.as_ref().map(|info| info.root) else {
            return Vec::new();
        };
        let mut order = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            order.push(id);
            if let Some(node) = lookup.get(&id) {
                for child in node.children().iter().rev() {
                    stack.push(*child);
                }
            }
        }
        order
            .into_iter()
            .filter_map(|id| lookup.get(&id).map(|node| NodeInfo::from_node(id, node)))
            .collect()
    }

    fn dump(&self) -> String {
        self.nodes()
            .iter()
            .map(|node| {
                format!(
                    "{:?} label={:?} value={:?} placeholder={:?} ro={} toggled={:?} set={}",
                    node.role,
                    node.label,
                    node.value.as_deref().map(|v| v.chars().take(60).collect::<String>()),
                    node.placeholder,
                    node.read_only,
                    node.toggled,
                    node.has_set_value
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn click_action(&mut self, target: NodeId, what: &str) {
        assert!(
            self.ctx.accessibility_action(ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: target,
                data: None,
            }),
            "{what} 的 Click 动作被拒绝\n{}",
            self.dump()
        );
        self.frame();
    }

    /// 按占位符或当前值定位可编辑输入框并写入文本，写入后核对控件值。
    fn set_input(&mut self, spec: &str, value: &str) {
        let nodes = self.nodes();
        let found = nodes
            .iter()
            .find(|node| node.is_editable_text() && node.input_spec() == Some(spec))
            .cloned()
            .unwrap_or_else(|| {
                let available: Vec<String> = nodes
                    .iter()
                    .filter(|node| node.is_editable_text())
                    .map(|node| format!("{:?}", node.input_spec()))
                    .collect();
                panic!("找不到输入框 {spec:?}，现有：{available:?}\n{}", self.dump());
            });
        self.write_input(found, value, &format!("输入框 {spec:?}"));
    }

    /// 写入当前界面唯一的可编辑多行输入框，用于同一主输入框的多次改写。
    fn set_unique_multiline(&mut self, value: &str) {
        let inputs: Vec<NodeInfo> = self
            .nodes()
            .into_iter()
            .filter(|node| node.is_editable_text() && node.role == Role::MultilineTextInput)
            .collect();
        assert_eq!(
            inputs.len(),
            1,
            "期望界面只有一个可编辑多行输入框，实际：{:?}\n{}",
            inputs.iter().map(|node| node.input_spec()).collect::<Vec<_>>(),
            self.dump()
        );
        self.write_input(inputs[0].clone(), value, "多行输入框");
    }

    /// 通过无障碍 SetValue 动作写入指定节点，并回读核对值。
    fn write_input(&mut self, found: NodeInfo, value: &str, what: &str) {
        assert!(
            found.has_set_value,
            "{what} 未开放 SetValue 动作\n{}",
            self.dump()
        );
        assert!(
            self.ctx.accessibility_action(ActionRequest {
                action: Action::SetValue,
                target_tree: TreeId::ROOT,
                target_node: found.id,
                data: Some(ActionData::Value(value.to_string().into())),
            }),
            "SetValue 被拒绝：{what}"
        );
        self.frame();
        let after = self
            .nodes()
            .into_iter()
            .find(|node| node.id == found.id)
            .expect("输入框写入后应仍存在");
        assert_eq!(
            after.value.as_deref(),
            Some(value),
            "{what} 写入后值不符\n{}",
            self.dump()
        );
    }

    /// 当前无障碍树中的 Alert 节点文本（含标题与正文）。
    fn alerts(&self) -> Vec<String> {
        self.nodes()
            .iter()
            .filter(|node| node.role == Role::Alert)
            .map(NodeInfo::text)
            .collect()
    }

    fn assert_alert_contains(&self, expected: &str) {
        let alerts = self.alerts();
        assert!(
            alerts.iter().any(|alert| alert.contains(expected)),
            "告警未找到 {expected:?}，实际告警：{alerts:?}\n{}",
            self.dump()
        );
    }

    fn assert_no_alert(&self) {
        let alerts = self.alerts();
        assert!(alerts.is_empty(), "不应存在告警：{alerts:?}");
    }

    /// 当前无障碍树里的状态提示（toast）文本；`Role::Status` 只由 toast 使用。
    fn status_texts(&self) -> Vec<String> {
        self.nodes()
            .iter()
            .filter(|node| node.role == Role::Status)
            .map(NodeInfo::text)
            .collect()
    }

    /// 输出区空态：没有只读输出框，界面包含统一空态提示。
    fn assert_empty_state(&self) {
        let outputs = self.outputs();
        assert!(outputs.is_empty(), "空态不应渲染只读输出框：{outputs:?}");
        self.assert_text_contains("暂无结果");
    }

    fn assert_no_empty_state(&self) {
        assert!(
            !self.all_text().contains("暂无结果"),
            "已有输出时不应再显示空态提示\n{}",
            self.dump()
        );
    }

    fn assert_output_equals(&self, expected: &str) {
        let outputs = self.outputs();
        assert_eq!(
            outputs.len(),
            1,
            "期望恰好 1 个只读输出框，实际：{outputs:?}\n{}",
            self.dump()
        );
        assert_eq!(outputs[0], expected);
    }

    fn has_image(&self, alt: &str) -> bool {
        self.nodes()
            .iter()
            .any(|node| node.role == Role::Image && node.label.as_deref() == Some(alt))
    }

    /// 取离屏渲染结果中指定物理像素的 RGB 值（忽略透明度高位）。
    fn pixel_rgb(&self, x: u32, y: u32) -> u32 {
        let snapshot = self.target.snapshot();
        snapshot.pixels[(y * snapshot.width + x) as usize] & 0x00ff_ffff
    }

    /// 整张离屏画面里是否出现过指定 RGB 像素。
    fn has_rgb(&self, rgb: u32) -> bool {
        self.target
            .snapshot()
            .pixels
            .iter()
            .any(|pixel| pixel & 0x00ff_ffff == rgb)
    }

    fn find_button(&self, label: &str) -> NodeId {
        self.nodes()
            .iter()
            .find(|node| node.role == Role::Button && node.label.as_deref() == Some(label))
            .map(|node| node.id)
            .unwrap_or_else(|| panic!("找不到按钮 {label:?}\n{}", self.dump()))
    }

    fn click(&mut self, label: &str) {
        let id = self.find_button(label);
        self.click_action(id, &format!("按钮 {label:?}"));
    }

    fn click_checkbox(&mut self, label: &str) {
        let before = self
            .nodes()
            .into_iter()
            .find(|node| node.role == Role::CheckBox && node.label.as_deref() == Some(label))
            .unwrap_or_else(|| panic!("找不到复选框 {label:?}\n{}", self.dump()));
        let toggled_before = before.toggled;
        self.click_action(before.id, &format!("复选框 {label:?}"));
        let after = self
            .nodes()
            .into_iter()
            .find(|node| node.id == before.id)
            .expect("复选框点击后应仍存在");
        assert_ne!(
            after.toggled, toggled_before,
            "复选框 {label:?} 点击后状态未变化\n{}",
            self.dump()
        );
    }

    /// 打开当前值为 `current` 的下拉框并选择 `option`，最后核对下拉框显示值。
    fn choose_combo(&mut self, current: &str, option: &str) {
        let combo = self
            .nodes()
            .into_iter()
            .find(|node| node.role == Role::ComboBox && node.value.as_deref() == Some(current))
            .unwrap_or_else(|| panic!("找不到当前值为 {current:?} 的下拉框\n{}", self.dump()));
        self.click_action(combo.id, &format!("下拉框 {current:?}"));
        let item = self
            .nodes()
            .into_iter()
            .find(|node| node.role == Role::ListBoxOption && node.label.as_deref() == Some(option))
            .unwrap_or_else(|| panic!("下拉框里找不到选项 {option:?}\n{}", self.dump()));
        self.click_action(item.id, &format!("选项 {option:?}"));
        let texts: Vec<Option<String>> = self
            .nodes()
            .into_iter()
            .filter(|node| node.role == Role::ComboBox)
            .map(|node| node.value)
            .collect();
        assert!(
            texts.iter().any(|value| value.as_deref() == Some(option)),
            "下拉框未切换到 {option:?}，当前：{texts:?}\n{}",
            self.dump()
        );
    }

    /// 所有只读输出框的当前值（按界面顺序）。
    fn outputs(&self) -> Vec<String> {
        self.nodes()
            .iter()
            .filter(|node| node.is_output_text())
            .map(|node| node.value.clone().unwrap_or_default())
            .collect()
    }

    fn editable_values(&self) -> Vec<String> {
        self.nodes()
            .iter()
            .filter(|node| node.is_editable_text())
            .map(|node| node.value.clone().unwrap_or_default())
            .collect()
    }

    fn all_text(&self) -> String {
        self.nodes().iter().map(NodeInfo::text).collect::<Vec<_>>().join("\n")
    }

    fn assert_heading(&self, expected: &str) {
        let headings: Vec<String> = self
            .nodes()
            .iter()
            .filter(|node| node.role == Role::Heading)
            .filter_map(|node| node.label.clone())
            .collect();
        assert!(
            headings.iter().any(|heading| heading.contains(expected)),
            "未渲染标题 {expected:?}，实际标题：{headings:?}"
        );
    }

    fn assert_text_contains(&self, expected: &str) {
        let text = self.all_text();
        assert!(
            text.contains(expected),
            "界面文本未找到 {expected:?}\n界面文本：\n{text}"
        );
    }

    fn assert_output_contains(&self, expected: &str) {
        let outputs = self.outputs();
        assert!(
            outputs.iter().any(|output| output.contains(expected)),
            "输出框未找到 {expected:?}，实际输出：{outputs:?}"
        );
    }

    /// 初始渲染核对：标题、动作按钮、指定输入框同时存在，并写入渲染日志。
    fn assert_rendered(&self, key: &str, heading: &str, button: &str, input_spec: &str) {
        self.assert_heading(heading);
        self.find_button(button);
        let nodes = self.nodes();
        let inputs: Vec<&NodeInfo> = nodes.iter().filter(|node| node.is_editable_text()).collect();
        assert!(!inputs.is_empty(), "{key} 未渲染可编辑输入框");
        assert!(
            inputs.iter().any(|node| node.input_spec() == Some(input_spec)),
            "{key} 缺少输入框 {input_spec:?}，实际：{:?}",
            inputs.iter().map(|node| node.input_spec()).collect::<Vec<_>>()
        );
        log_line(&format!(
            "[UI-RENDER] key={key} {}\n",
            self.describe_tree()
        ));
    }

    /// 交互完成后的通过记录，附带当前控件摘要与输出节选。
    fn pass(&self, key: &str, detail: &str) {
        let outputs = self.outputs();
        let excerpt: String = outputs
            .iter()
            .find(|output| !output.is_empty())
            .map(|output| output.chars().take(100).collect::<String>())
            .unwrap_or_default()
            .replace('\n', "\\n");
        let detail = detail.replace('\n', "\\n");
        log_line(&format!(
            "[UI-PASS] key={key} outputs={} excerpt={excerpt:?} | {detail}\n",
            outputs.len()
        ));
    }

    fn describe_tree(&self) -> String {
        let nodes = self.nodes();
        let headings: Vec<String> = nodes
            .iter()
            .filter(|node| node.role == Role::Heading)
            .filter_map(|node| node.label.clone())
            .collect();
        let buttons: Vec<String> = nodes
            .iter()
            .filter(|node| node.role == Role::Button)
            .filter_map(|node| node.label.clone())
            .collect();
        let inputs: Vec<String> = nodes
            .iter()
            .filter(|node| node.is_editable_text())
            .map(|node| {
                let raw = node.input_spec().unwrap_or("");
                if raw.chars().count() > 36 {
                    format!("{}…", raw.chars().take(36).collect::<String>())
                } else {
                    raw.to_string()
                }
            })
            .collect();
        let combos: Vec<String> = nodes
            .iter()
            .filter(|node| node.role == Role::ComboBox)
            .filter_map(|node| node.value.clone())
            .collect();
        let checkboxes: Vec<String> = nodes
            .iter()
            .filter(|node| node.role == Role::CheckBox)
            .filter_map(|node| node.label.clone())
            .collect();
        let outputs = nodes.iter().filter(|node| node.is_output_text()).count();
        format!(
            "headings={headings:?} buttons={buttons:?} inputs={inputs:?} combos={combos:?} checkboxes={checkboxes:?} readonly_outputs={outputs}"
        )
    }
}

/// 把日志打印到标准输出；若设置了 `DOGGY_UI_VERIFY_DIR`，同时追加写入文件。
fn log_line(line: &str) {
    print!("{line}");
    let Ok(dir) = std::env::var("DOGGY_UI_VERIFY_DIR") else {
        return;
    };
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|err| err.into_inner());
    let path = PathBuf::from(&dir);
    let dir = if path.is_absolute() {
        path
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(path)
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("ui-workbench.log"))
    {
        let _ = file.write_all(line.as_bytes());
    }
}

// ===================== 编码与格式转换（基础类） =====================

#[test]
fn ui_basic_tools() {
    // base64：编码与解码两种模式走下拉框切换
    let mut h = Harness::new("base64");
    h.assert_rendered("base64", "Base64", "转换", "输入要编码或解码的文本");
    h.set_input("输入要编码或解码的文本", "hello");
    h.click("转换");
    h.assert_output_contains("aGVsbG8=");
    h.assert_text_contains("输入 5 字节");
    h.choose_combo("编码", "解码");
    h.set_input("hello", "aGVsbG8=");
    h.click("转换");
    h.assert_output_contains("hello");
    h.pass("base64", "编码 hello -> aGVsbG8=；切到解码模式 aGVsbG8= -> hello");

    // url
    let mut h = Harness::new("url");
    h.assert_rendered("url", "URL 编解码", "执行", "输入 URL 或文本，批量模式每行一条");
    h.set_input("输入 URL 或文本，批量模式每行一条", "a b/中");
    h.click("执行");
    h.assert_output_contains("a%20b%2F%E4%B8%AD");
    h.pass("url", "单条编码 a b/中 -> a%20b%2F%E4%B8%AD");

    // uuid
    let mut h = Harness::new("uuid");
    h.assert_rendered("uuid", "UUID", "生成 v4", "1");
    h.set_input("1", "2");
    h.click("生成 v4");
    let output = h.outputs().into_iter().next().unwrap_or_default();
    let lines: Vec<&str> = output.lines().collect();
    assert_eq!(lines.len(), 2, "应生成 2 个 UUID，实际：{output:?}");
    for line in &lines {
        assert_eq!(line.len(), 36, "UUID 长度应为 36：{line:?}");
        assert_eq!(&line[14..15], "4", "UUID v4 版本位：{line:?}");
        assert!(matches!(&line[19..20], "8" | "9" | "a" | "b"), "UUID v4 变体位：{line:?}");
    }
    h.assert_text_contains("已生成 2 个 UUID v4");
    h.pass("uuid", "数量输入 2，点击生成得到 2 个合法 UUID v4");

    // naming
    let mut h = Harness::new("naming");
    h.assert_rendered("naming", "命名风格转换", "转换", "例如 user_profile_name 或 httpServer");
    h.set_input("例如 user_profile_name 或 httpServer", "user_profile_name");
    h.click("转换");
    h.assert_output_contains("pascal: UserProfileName");
    h.assert_output_contains("kebab: user-profile-name");
    h.pass("naming", "user_profile_name -> pascal/kebab 等风格");

    // b64hex
    let mut h = Harness::new("b64hex");
    h.assert_rendered("b64hex", "Base64 / Hex 互转", "识别并转换", "粘贴 Base64 或 Hex 文本");
    h.set_input("粘贴 Base64 或 Hex 文本", "68656c6c6f");
    h.click("识别并转换");
    h.assert_output_contains("hex");
    h.assert_output_contains("aGVsbG8=");
    h.pass("b64hex", "68656c6c6f 识别为 hex 并给出 base64 aGVsbG8=");

    // html-entity
    let mut h = Harness::new("html-entity");
    h.assert_rendered("html-entity", "HTML 实体", "执行", "输入文本或 HTML 实体");
    h.set_input("输入文本或 HTML 实体", "A中");
    h.click("执行");
    h.assert_output_contains("&#65;");
    h.assert_output_contains("&#20013;");
    h.pass("html-entity", "十进制编码 A中 -> &#65;&#20013;");

    // unicode
    let mut h = Harness::new("unicode");
    h.assert_rendered("unicode", "Unicode 转义", "执行", "输入文本或转义序列");
    h.set_input("输入文本或转义序列", "A你");
    h.click("执行");
    h.assert_output_contains("\\u0041\\u4F60");
    h.pass("unicode", "A你 -> \\u0041\\u4F60");

    // radix
    let mut h = Harness::new("radix");
    h.assert_rendered("radix", "进制转换", "转换", "支持 0b / 0o / 0x 前缀或十进制整数");
    h.set_input("支持 0b / 0o / 0x 前缀或十进制整数", "0xFF");
    h.click("转换");
    h.assert_output_contains("255");
    h.assert_text_contains("识别进制：16");
    h.pass("radix", "0xFF 自动识别十六进制，十进制输出 255");

    // data-convert
    let mut h = Harness::new("data-convert");
    h.assert_rendered("data-convert", "JSON 与 key=value 互转", "转换", "JSON 对象或每行一个 key=value");
    h.set_input("JSON 对象或每行一个 key=value", r#"{"a":1,"b":"x"}"#);
    h.click("转换");
    h.assert_output_contains("a=1\nb=x");
    h.pass("data-convert", "JSON 对象 -> a=1 / b=x 两行");
}

/// 基础转换工具的细分模式：错误恢复、参数选项与独立结果核对。
#[test]
fn ui_basic_tool_modes() {
    // base64：非法解码告警清空旧结果，再切回编码恢复
    let mut h = Harness::new("base64");
    h.set_unique_multiline("aGVsbG8=");
    h.choose_combo("编码", "解码");
    h.click("转换");
    h.assert_output_equals("hello");
    h.assert_text_contains("解码 5 字节");
    h.set_unique_multiline("not base64!");
    h.click("转换");
    h.assert_alert_contains("非法 Base64：包含不支持的字符");
    h.assert_empty_state();
    h.choose_combo("解码", "编码");
    h.set_unique_multiline("hello");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_equals("aGVsbG8=");
    h.assert_text_contains("输入 5 字节");
    h.assert_no_empty_state();
    h.pass("base64", "编码 hello 得 aGVsbG8=；解码非法输入告警空态后恢复编码");

    // url：批量解码逐行报错与恢复
    let mut h = Harness::new("url");
    h.choose_combo("单条编解码", "批量解码");
    h.set_unique_multiline("a%20b\n%ZZ");
    h.click("执行");
    h.assert_alert_contains("第 2 行：非法 URL 编码：URI malformed");
    h.assert_empty_state();
    h.set_unique_multiline("a%20b\n%E4%B8%AD%E6%96%87");
    h.click("执行");
    h.assert_no_alert();
    h.assert_output_equals("a b\n中文");
    h.assert_text_contains("全部行解码成功");
    h.pass("url", "批量解码报第 2 行错误；修正后得到 a b / 中文");

    // uuid：数量 3 生成 3 个独立 v4
    let mut h = Harness::new("uuid");
    h.set_input("1", "3");
    h.click("生成 v4");
    let rendered = h.outputs();
    assert_eq!(rendered.len(), 1, "UUID 结果应汇总在一个只读输出框，实际：{rendered:?}");
    let uuids: Vec<&str> = rendered[0].lines().collect();
    assert_eq!(uuids.len(), 3, "应生成 3 个 UUID，实际：{uuids:?}");
    for item in &uuids {
        assert!(is_uuid_v4(item), "UUID v4 格式不符：{item}");
    }
    h.assert_text_contains("已生成 3 个 UUID v4");
    assert!(h.editable_values().contains(&"3".to_string()), "数量输入应保持 3");
    h.pass("uuid", "数量 3 生成 3 个独立 UUID v4，版本位 4 与变体位 8/9/a/b");

    // 命名风格：7 种风格全部核对
    let mut h = Harness::new("naming");
    h.set_unique_multiline("user_profile_name");
    h.click("转换");
    h.assert_output_equals("space: user profile name\ncamelSpace: User Profile Name\nkebab: user-profile-name\nsnakeUpper: USER_PROFILE_NAME\npascal: UserProfileName\ncamel: userProfileName\nsnake: user_profile_name");
    h.pass("naming", "user_profile_name 输出 7 种命名风格");

    // Base64 / Hex：双向识别
    let mut h = Harness::new("b64hex");
    h.set_unique_multiline("68656c6c6f");
    h.click("识别并转换");
    h.assert_output_equals("识别结果: hex\nUTF-8 文本: hello\nBase64: aGVsbG8=");
    h.set_unique_multiline("aGVsbG8=");
    h.click("识别并转换");
    h.assert_output_equals("识别结果: base64\nUTF-8 文本: hello\nHex: 68656c6c6f");
    h.pass("b64hex", "hex 68656c6c6f 与 Base64 aGVsbG8= 互相识别并还原 hello");

    // HTML 实体：十六进制编码与解码
    let mut h = Harness::new("html-entity");
    h.choose_combo("十进制编码", "十六进制编码");
    h.set_unique_multiline("<div>");
    h.click("执行");
    h.assert_output_equals("&#x3C;&#x64;&#x69;&#x76;&#x3E;");
    h.choose_combo("十六进制编码", "解码");
    h.set_unique_multiline("&#x3C;&#x64;&#x69;&#x76;&#x3E;");
    h.click("执行");
    h.assert_output_equals("<div>");
    h.pass("html-entity", "<div> 十六进制实体编码为 &#x3C;&#x64;&#x69;&#x76;&#x3E; 并解码还原");

    // Unicode：反转义与转义
    let mut h = Harness::new("unicode");
    h.choose_combo("\\uXXXX 转义", "\\uXXXX 反转义");
    h.set_unique_multiline("\\u4F60\\u597D");
    h.click("执行");
    h.assert_output_equals("你好");
    h.choose_combo("\\uXXXX 反转义", "\\uXXXX 转义");
    h.set_unique_multiline("你好");
    h.click("执行");
    h.assert_output_equals("\\u4F60\\u597D");
    h.pass("unicode", "\\u4F60\\u597D 与 你好 双向转换");

    // 进制：指定源进制 16
    let mut h = Harness::new("radix");
    h.choose_combo("自动识别", "源进制 16");
    h.set_unique_multiline("ff");
    h.click("转换");
    h.assert_text_contains("识别进制：16");
    h.assert_output_equals("二进制: 11111111\n八进制: 377\n十进制: 255\n十六进制: FF");
    h.pass("radix", "源进制 16 的 ff 输出 11111111/377/255/FF");

    // key=value 互转
    let mut h = Harness::new("data-convert");
    h.set_unique_multiline("{\"a\":1,\"b\":\"x\"}");
    h.click("转换");
    h.assert_output_equals("a=1\nb=x");
    h.choose_combo("JSON 对象 -> key=value", "key=value -> JSON 对象");
    h.set_unique_multiline("a=1\nb=x");
    h.click("转换");
    h.assert_output_equals("{\n  \"a\": \"1\",\n  \"b\": \"x\"\n}");
    h.pass("data-convert", "JSON 对象与 key=value 双向转换结果符合预期");
}

// ===================== 共享交互（复制反馈） =====================

/// 复制反馈：空输出不渲染复制按钮；有输出时点击复制把结果写入剪贴板，并弹出一次「已复制」状态提示。
///
/// 提示走 `Role::Status`（toast），不得冒充错误告警，也不影响后续结果展示。
#[test]
fn ui_copy_button_feedback() {
    let mut h = Harness::new("base64");
    let copy_buttons = h
        .nodes()
        .into_iter()
        .filter(|node| node.role == Role::Button && node.label.as_deref() == Some("复制结果"))
        .count();
    assert_eq!(copy_buttons, 0, "空输出时不应出现复制按钮\n{}", h.dump());
    h.set_input("输入要编码或解码的文本", "hello");
    h.click("转换");
    h.assert_output_equals("aGVsbG8=");
    assert!(
        h.status_texts().is_empty(),
        "未复制时不应有状态提示：{:?}",
        h.status_texts()
    );
    h.click("复制结果");
    assert_eq!(
        h.clipboard.as_deref(),
        Some("aGVsbG8="),
        "复制按钮应把当前输出交给剪贴板"
    );
    let statuses = h.status_texts();
    assert!(
        statuses.iter().any(|text| text.contains("已复制")),
        "复制后应弹出已复制提示，实际状态提示：{statuses:?}\n{}",
        h.dump()
    );
    h.assert_no_alert();
    h.assert_output_equals("aGVsbG8=");
    h.pass("base64", "空输出无复制按钮；点击复制得到剪贴板 aGVsbG8= 与「已复制到剪贴板」状态提示");
}

// ===================== 结构化文本与表格 =====================

#[test]
fn ui_format_tools() {
    // json：格式化为 Tab 缩进
    let mut h = Harness::new("json");
    h.assert_rendered("json", "JSON 工具", "执行", "粘贴 JSON 文本");
    h.set_input("粘贴 JSON 文本", r#"{"b":1,"a":[1,2]}"#);
    h.click("执行");
    h.assert_output_contains("  \"b\": 1");
    h.click_checkbox("Tab 缩进");
    h.click("执行");
    h.assert_output_contains("\t\"b\": 1");
    h.pass("json", "格式化输出缩进正确；勾选 Tab 缩进后改为制表符缩进");

    // json-schema
    let mut h = Harness::new("json-schema");
    h.assert_rendered("json-schema", "JSON Schema 推断", "推断", r#"{"id": 1, "name": "a"}"#);
    h.set_input(r#"{"id": 1, "name": "a"}"#, r#"{"id":1,"name":"a"}"#);
    h.click("推断");
    h.assert_output_contains("$schema");
    h.assert_output_contains("\"id\"");
    h.pass("json-schema", "推断样例的 JSON Schema，包含 $schema 与 id 字段");

    // jsonpath
    let mut h = Harness::new("jsonpath");
    h.assert_rendered("jsonpath", "JSONPath 查询", "查询", "粘贴 JSON 文本");
    h.set_input("粘贴 JSON 文本", r#"{"items":[{"name":"Ada"},{"name":"Bob"}]}"#);
    h.set_input("$", "$.items[*].name");
    h.click("查询");
    h.assert_output_contains("Ada");
    h.assert_output_contains("Bob");
    h.assert_text_contains("命中 2 项");
    h.pass("jsonpath", "$.items[*].name 命中 Ada、Bob 两项");

    // toml
    let mut h = Harness::new("toml");
    h.assert_rendered("toml", "TOML 解析", "解析为 JSON", "[server]\nport = 8080");
    h.set_input("[server]\nport = 8080", "[server]\nport = 8080");
    h.click("解析为 JSON");
    h.assert_output_contains("\"port\": 8080");
    h.pass("toml", "TOML [server] port=8080 -> JSON 含 port 8080");

    // csv
    let mut h = Harness::new("csv");
    h.assert_rendered("csv", "CSV 互转", "转换", "name,age\nAda,36");
    h.set_input("name,age\nAda,36", "name,age\nAda,36");
    h.click("转换");
    h.assert_output_contains("\"name\": \"Ada\"");
    h.assert_output_contains("\"age\": \"36\"");
    h.pass("csv", "CSV -> JSON 对象数组 name=Ada / age=36");

    // markdown
    let mut h = Harness::new("markdown");
    h.assert_rendered("markdown", "Markdown 预览", "转 HTML", "# 标题\n- 列表项");
    h.set_input("# 标题\n- 列表项", "# 标题\n- 列表项");
    h.click("转 HTML");
    h.assert_output_contains("<h1>标题</h1>");
    h.assert_output_contains("<li>列表项</li>");
    h.pass("markdown", "标题与列表转换为 <h1> 与 <li>");

    // sql
    let mut h = Harness::new("sql");
    h.assert_rendered("sql", "SQL 工具", "执行", "select * from users where id = 1");
    h.set_input("select * from users where id = 1", "select * from users where id = 1");
    h.click("执行");
    h.assert_output_contains("SELECT");
    h.assert_output_contains("FROM");
    h.pass("sql", "格式化 select 语句为关键字大写多行");

    // excel：勾选首行为表头后按表头转 JSON 对象
    let mut h = Harness::new("excel");
    h.assert_rendered("excel", "表格 / Excel 转换", "转换", "name,age\nAda,36");
    h.set_input("name,age\nAda,36", "name,age\nAda,36");
    h.click_checkbox("首行为表头");
    h.click("转换");
    h.assert_output_contains("\"name\": \"Ada\"");
    h.assert_output_contains("\"age\": \"36\"");
    h.assert_text_contains("共 2 行");
    h.pass("excel", "勾选首行为表头后表格转 JSON 对象，字段 name/age 正确");
}

/// 结构化文本与表格的细分模式：JSON 8 种模式、错误恢复、Schema required、JSONPath 错误、CSV 分隔符、表格列类型。
#[test]
fn ui_format_tool_modes() {
    // JSON：一键修复 / 压缩 / 校验非法告警空态 / 字段升序 / 转义 / 反转义 / Tab 缩进
    let mut h = Harness::new("json");
    h.choose_combo("格式化", "一键修复");
    h.set_unique_multiline("{a:1}");
    h.click("执行");
    h.assert_no_alert();
    h.assert_output_equals("{\"a\":1}");
    h.assert_text_contains("已修复：为键名添加引号");
    h.assert_no_empty_state();

    h.set_unique_multiline("{\n  \"a\": 1\n}");
    h.choose_combo("一键修复", "压缩");
    h.click("执行");
    h.assert_output_equals("{\"a\":1}");

    h.choose_combo("压缩", "校验");
    h.click("执行");
    h.assert_output_equals("JSON 合法");
    h.set_unique_multiline("{bad}");
    h.click("执行");
    h.assert_alert_contains("第 1 行");
    h.assert_empty_state();
    h.set_unique_multiline("[1,2]");
    h.click("执行");
    h.assert_no_alert();
    h.assert_output_equals("JSON 合法");
    h.assert_no_empty_state();

    h.choose_combo("校验", "字段升序");
    h.set_unique_multiline("{\"b\":2,\"a\":1}");
    h.click("执行");
    h.assert_output_equals("{\n  \"a\": 1,\n  \"b\": 2\n}");
    h.choose_combo("字段升序", "转义");
    h.click("执行");
    h.assert_output_equals("{\\\"b\\\":2,\\\"a\\\":1}");
    h.choose_combo("转义", "反转义");
    h.set_unique_multiline("{\\\"b\\\":2,\\\"a\\\":1}");
    h.click("执行");
    h.assert_output_equals("{\"b\":2,\"a\":1}");
    h.choose_combo("反转义", "格式化");
    h.set_unique_multiline("{\"b\":2,\"a\":1}");
    h.click_checkbox("Tab 缩进");
    h.click("执行");
    h.assert_output_equals("{\n\t\"b\": 2,\n\t\"a\": 1\n}");
    h.pass("json", "修复/压缩/校验/字段升序/转义/反转义/Tab 缩进结果正确；非法 JSON 告警空态后恢复");

    // JSON Schema：required 选项与非法输入告警恢复
    let mut h = Harness::new("json-schema");
    h.click_checkbox("输出 required");
    h.set_unique_multiline("{\"id\":1,\"name\":\"a\"}");
    h.click("推断");
    h.assert_no_alert();
    h.assert_output_contains("\"required\": [");
    h.assert_output_contains("\"name\"");
    h.set_unique_multiline("{bad}");
    h.click("推断");
    h.assert_alert_contains("第 1 行");
    h.assert_empty_state();
    h.set_unique_multiline("{\"id\":1}");
    h.click("推断");
    h.assert_no_alert();
    h.assert_output_contains("\"required\": [");
    h.pass("json-schema", "勾选 required 输出 required 列表；非法 JSON 告警空态后恢复");

    // JSONPath：命中、表达式错误告警、索引分组恢复
    let mut h = Harness::new("jsonpath");
    h.set_unique_multiline("{\"items\":[{\"name\":\"Ada\"},{\"name\":\"Bob\"}]}");
    h.set_input("$", "$.items[*].name");
    h.click("查询");
    h.assert_output_equals("[\n  \"Ada\",\n  \"Bob\"\n]");
    h.assert_text_contains("命中 2 项");
    h.set_input("$.items[*].name", "items");
    h.click("查询");
    h.assert_alert_contains("JSONPath 必须以 $ 开头");
    h.assert_empty_state();
    h.set_input("items", "$.items[1].name");
    h.click("查询");
    h.assert_no_alert();
    h.assert_output_equals("[\n  \"Bob\"\n]");
    h.assert_text_contains("命中 1 项");
    h.assert_no_empty_state();
    h.pass("jsonpath", "$.items[*].name 命中 Ada/Bob；非法表达式告警空态后 $.items[1].name 命中 Bob");

    // CSV：JSON -> CSV 与分隔符切换
    let mut h = Harness::new("csv");
    h.choose_combo("CSV -> JSON", "JSON -> CSV");
    h.set_unique_multiline("[{\"name\":\"Ada\",\"note\":\"hi, there\"}]");
    h.click("转换");
    h.assert_output_equals("name,note\nAda,\"hi, there\"");
    h.set_input(",", ";");
    h.click("转换");
    h.assert_output_equals("name;note\nAda;\"hi, there\"");
    h.pass("csv", "JSON -> CSV 保留逗号字段引号；分隔符 ; 后字段分隔符改为分号，逗号字段仍保留引号");

    // 表格 / Excel：列类型 number,boolean 在数组与对象模式生效
    let mut h = Harness::new("excel");
    h.choose_combo("表格 -> JSON 对象", "表格 -> JSON 数组");
    h.set_input("number,boolean", "number,boolean");
    h.set_unique_multiline("42,true\n7,false");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_equals("[\n  [\n    42,\n    true\n  ],\n  [\n    7,\n    false\n  ]\n]");
    h.assert_text_contains("列类型：number,boolean");
    h.assert_text_contains("共 2 行");
    h.choose_combo("表格 -> JSON 数组", "表格 -> JSON 对象");
    h.click_checkbox("首行为表头");
    h.set_unique_multiline("count,active\n42,true");
    h.click("转换");
    h.assert_output_equals("[\n  {\n    \"count\": 42,\n    \"active\": true\n  }\n]");
    h.assert_text_contains("列类型：number,boolean");
    h.pass("excel", "列类型 number,boolean 在数组与对象模式均转换为数字与布尔");
}

// ===================== 文本与内容处理 =====================

#[test]
fn ui_text_tools() {
    // text
    let mut h = Harness::new("text");
    h.assert_rendered("text", "文本处理", "执行", "每行一条文本");
    h.set_input("每行一条文本", "a\nb\na");
    h.click("执行");
    h.assert_output_contains("a\nb");
    assert_eq!(h.outputs().into_iter().next().unwrap_or_default(), "a\nb");
    h.pass("text", "去重 a/b/a -> a\\nb");

    // text-sort
    let mut h = Harness::new("text-sort");
    h.assert_rendered("text-sort", "文本排序", "执行", "每行一条文本");
    h.set_input("每行一条文本", "b\na\nc");
    h.click("执行");
    assert_eq!(h.outputs().into_iter().next().unwrap_or_default(), "a\nb\nc");
    h.pass("text-sort", "升序 b/a/c -> a\\nb\\nc");

    // charcount
    let mut h = Harness::new("charcount");
    h.assert_rendered("charcount", "字符统计", "统计", "粘贴要统计的文本");
    h.set_input("粘贴要统计的文本", "你好 a1\nb");
    h.click("统计");
    h.assert_output_contains("字符数: 7");
    h.assert_output_contains("UTF-8 字节数: 11");
    h.assert_output_contains("中文字符: 2");
    h.pass("charcount", "统计 你好 a1\\nb：字符 7、字节 11、中文 2");

    // mask
    let mut h = Harness::new("mask");
    h.assert_rendered("mask", "数据脱敏", "脱敏", "粘贴纯文本或 JSON");
    h.set_input("粘贴纯文本或 JSON", "13800138000");
    h.click("脱敏");
    h.assert_output_contains("138****8000");
    h.assert_text_contains("脱敏类型：auto");
    h.pass("mask", "合成手机号 13800138000 -> 138****8000");

    // regex
    let mut h = Harness::new("regex");
    h.assert_rendered("regex", "正则测试", "测试", r"\d+---订单 123 和 456");
    h.set_input(r"\d+---订单 123 和 456", r"\d+---订单 123 和 456");
    h.click("测试");
    h.assert_output_contains("序号 3: 123");
    h.assert_output_contains("序号 9: 456");
    h.assert_text_contains("匹配 2 处");
    h.pass("regex", r"\d+ 在订单文本中命中 123、456 两处");

    // color
    let mut h = Harness::new("color");
    h.assert_rendered("color", "颜色转换", "转换", "#0EA5E9 或 rgb(14, 165, 233)");
    h.set_input("#0EA5E9 或 rgb(14, 165, 233)", "#0ea5e9");
    h.click("转换");
    h.assert_output_contains("HEX: #0EA5E9");
    h.assert_output_contains("rgb(14, 165, 233)");
    h.pass("color", "#0ea5e9 -> HEX #0EA5E9 与 rgb(14, 165, 233)");

    // password
    let mut h = Harness::new("password");
    h.assert_rendered("password", "随机密码", "生成", "20");
    h.set_input("20", "8");
    h.click("生成");
    let password = h.outputs().into_iter().next().unwrap_or_default();
    assert_eq!(password.chars().count(), 8, "密码长度应为 8：{password:?}");
    h.assert_text_contains("实际长度 8（限制 8~128）");
    h.pass("password", "长度输入 8，生成 8 位随机口令");

    // mock
    let mut h = Harness::new("mock");
    h.assert_rendered("mock", "Mock 数据", "生成", "10");
    h.set_input("10", "3");
    h.click("生成");
    let mock = h.outputs().into_iter().next().unwrap_or_default();
    assert_eq!(mock.lines().count(), 3, "应生成 3 行 Mock 数据：{mock:?}");
    h.assert_text_contains("数量: 3");
    h.assert_text_contains("类型: name");
    h.pass("mock", "数量输入 3，生成 3 行姓名类 Mock 数据");

    // diff
    let mut h = Harness::new("diff");
    h.assert_rendered("diff", "文本对比", "对比", "原文");
    h.set_input("原文", "a\nb");
    h.set_input("新文本", "a\nB");
    h.click("对比");
    h.assert_output_contains("[change]");
    h.assert_text_contains("修改: 1");
    h.click("左应用到右");
    let values = h.editable_values();
    assert_eq!(values, vec!["a\nb".to_string(), "a\nb".to_string()]);
    h.assert_text_contains("已把左侧内容覆盖到右侧");
    h.pass("diff", "对比 a/b 与 a/B 得到 1 处修改；左应用到右后两侧均为 a\\nb");
}

/// 文本与内容工具的细分模式：文本选项、字符统计、脱敏/正则/颜色错误恢复、密码钳制、Mock 格式与 JSON 对比。
#[test]
fn ui_text_tool_modes() {
    // text：标题化与自定义起始行号
    let mut h = Harness::new("text");
    h.choose_combo("去重", "标题化");
    h.set_unique_multiline("hello_world-foo");
    h.click("执行");
    h.assert_output_equals("Hello World Foo");
    h.choose_combo("标题化", "加行号");
    h.set_unique_multiline("a\nb");
    h.set_input("1", "9");
    h.click("执行");
    h.assert_output_equals(" 9. a\n10. b");
    h.pass("text", "标题化 hello_world-foo 得 Hello World Foo；起始行号 9 编号为 9/10");

    // text-sort：长度降序
    let mut h = Harness::new("text-sort");
    h.choose_combo("升序", "长度降序");
    h.set_unique_multiline("a\nbbb\ncc");
    h.click("执行");
    h.assert_output_equals("bbb\ncc\na");
    h.pass("text-sort", "长度降序 a/bbb/cc 排序为 bbb/cc/a");

    // 字符统计：独立核对各项计数
    let mut h = Harness::new("charcount");
    h.set_unique_multiline("你好 a1\nb");
    h.click("统计");
    h.assert_output_equals("字符数: 7\n不含空白字符数: 5\nUTF-8 字节数: 11\n行数: 2\n中文字符: 2\n英文单词: 2\n数字: 1\n空白: 2");
    h.pass("charcount", "你好 a1\\nb 统计字符 7、非空白 5、字节 11、行 2、中文 2、单词 2、数字 1、空白 2");

    // 脱敏：JSON 字段模式 + 非法 JSON 告警空态后恢复
    let mut h = Harness::new("mask");
    let masked_input = "{\"name\":\"张三\",\"phone\":\"13800138000\",\"other\":\"ok\"}";
    let masked_output = "{\n  \"name\": \"张*\",\n  \"phone\": \"138****8000\",\n  \"other\": \"ok\"\n}";
    h.choose_combo("自动", "JSON 字段");
    h.set_input("粘贴纯文本或 JSON", masked_input);
    h.click("脱敏");
    h.assert_no_alert();
    h.assert_output_equals(masked_output);
    h.assert_text_contains("脱敏类型：json");
    h.set_input(masked_input, "{bad");
    h.click("脱敏");
    h.assert_alert_contains("JSON 解析失败");
    h.assert_empty_state();
    h.set_input("{bad", masked_input);
    h.click("脱敏");
    h.assert_no_alert();
    h.assert_output_equals(masked_output);
    h.assert_no_empty_state();
    h.pass("mask", "JSON 字段模式脱敏 name/phone 保留 other；非法 JSON 告警空态后恢复");

    // 正则：索引按字符计、flags 参与结果、非法正则告警恢复
    let mut h = Harness::new("regex");
    h.set_unique_multiline("\\d+---订单 123 和 456");
    h.set_input("g/i/m/s", "i");
    h.click("测试");
    h.assert_no_alert();
    h.assert_output_equals("序号 3: 123  分组: []\n序号 9: 456  分组: []");
    h.assert_text_contains("匹配 2 处，flags=ig");
    h.set_unique_multiline("(---abc");
    h.click("测试");
    h.assert_alert_contains("正则表达式无效");
    h.assert_empty_state();
    h.set_unique_multiline("(\\d+)---订单 123");
    h.click("测试");
    h.assert_no_alert();
    h.assert_output_equals("序号 3: 123  分组: [\"123\"]");
    h.pass("regex", "flags=i 时匹配 123/456 下标 3/9；非法正则告警空态后分组捕获恢复");

    // 颜色：#rgb 简写归一化与非法格式告警恢复
    let mut h = Harness::new("color");
    h.set_input("#0EA5E9 或 rgb(14, 165, 233)", "#abc");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_equals("HEX: #AABBCC\nRGB: rgb(170, 187, 204)\nHSL: hsl(210, 25%, 73%)\n\nCSS 变量:\n--color: #AABBCC;\n--color-rgb: 170, 187, 204;\n--color-hsl: 210 25% 73%;");
    h.set_input("#abc", "not-a-color");
    h.click("转换");
    h.assert_alert_contains("颜色格式暂支持 #RGB、#RRGGBB、rgb(r,g,b)");
    h.assert_empty_state();
    h.set_input("not-a-color", "rgb(255, 0, 0)");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_contains("HEX: #FF0000");
    h.assert_output_contains("RGB: rgb(255, 0, 0)");
    h.pass("color", "#abc -> #AABBCC / rgb(170,187,204) / hsl(210,25%,73%)；非法格式告警空态后恢复");

    // 随机密码：长度 8 与钳制到 128
    let mut h = Harness::new("password");
    h.set_input("20", "8");
    h.click("生成");
    let generated = h.outputs();
    assert_eq!(generated.len(), 1, "密码应只渲染一个输出框");
    assert_eq!(generated[0].chars().count(), 8, "8 位长度不符：{:?}", generated[0]);
    let allowed = "ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*_-+=";
    assert!(
        generated[0].chars().all(|c| allowed.contains(c)),
        "密码字符集不合法：{:?}",
        generated[0]
    );
    h.assert_text_contains("实际长度 8（限制 8~128）");
    h.set_input("8", "999");
    h.click("生成");
    assert_eq!(
        h.outputs()[0].chars().count(),
        128,
        "999 应钳制到 128 位：{:?}",
        h.outputs()[0]
    );
    h.assert_text_contains("实际长度 128（限制 8~128）");
    h.pass("password", "长度 8 生成 8 位合法字符；999 被钳制到 128 位");

    // Mock：UUID 类型、JSON 与 jsonlines 格式
    let mut h = Harness::new("mock");
    h.choose_combo("姓名", "UUID");
    h.choose_combo("lines", "json");
    h.set_input("10", "2");
    h.click("生成");
    h.assert_no_alert();
    let mock_json = h.outputs();
    let mock_values: Vec<String> = serde_json::from_str(&mock_json[0]).expect("Mock JSON 应可解析");
    assert_eq!(mock_values.len(), 2, "Mock JSON 应含 2 条");
    for value in &mock_values {
        assert!(is_uuid_v4(value), "Mock UUID 格式不符：{value}");
    }
    h.assert_text_contains("类型: uuid");
    h.assert_text_contains("数量: 2");
    h.assert_text_contains("格式: json");
    h.choose_combo("json", "jsonlines");
    h.click("生成");
    let jsonlines = h.outputs();
    let lines: Vec<&str> = jsonlines[0].lines().collect();
    assert_eq!(lines.len(), 2, "jsonlines 应为 2 行");
    for line in lines {
        let decoded: String = serde_json::from_str(line).expect("jsonlines 每行应为 JSON 字符串");
        assert!(is_uuid_v4(&decoded), "jsonlines UUID 格式不符：{decoded}");
    }
    h.assert_text_contains("格式: jsonlines");
    h.pass("mock", "UUID 类型在 json/jsonlines 各生成 2 条，独立解析校验 UUID v4");

    // 文本对比：JSON 模式格式化后比较、非法 JSON 追加错误说明并可恢复
    let mut h = Harness::new("diff");
    h.choose_combo("文本对比", "JSON 对比");
    h.set_input("原文", "{\"a\":1}");
    h.set_input("新文本", "{\n  \"a\": 1\n}");
    h.click("对比");
    h.assert_text_contains("总行数: 3");
    h.assert_text_contains("相同: 3");
    h.assert_output_contains("[equal] L1:{ | R1:{");
    h.assert_output_contains("[equal] L2:  \"a\": 1 | R2:  \"a\": 1");
    h.assert_output_contains("[equal] L3:} | R3:}");
    h.set_input("{\"a\":1}", "{bad");
    h.click("对比");
    h.assert_text_contains("左侧 JSON 错误: 第 1 行");
    h.assert_no_alert();
    h.assert_no_empty_state();
    h.set_input("{bad", "{\"a\":2}");
    h.click("对比");
    assert!(
        !h.all_text().contains("左侧 JSON 错误"),
        "合法 JSON 不应保留错误说明\n{}",
        h.dump()
    );
    h.assert_text_contains("修改: 1");
    h.pass("diff", "JSON 模式判为 3 行相同；非法 JSON 追加第 1 行错误说明，恢复后消失");
}

// ===================== 时间与数据生成 =====================

#[test]
fn ui_time_tools() {
    // time
    let mut h = Harness::new("time");
    h.assert_rendered("time", "时间戳转换", "转换", "1700000000 或 2026-04-23 12:00:00");
    h.set_input("1700000000 或 2026-04-23 12:00:00", "1700000000");
    h.click("转换");
    h.assert_output_contains("标准时间(秒): 2023-11-14 22:13:20");
    h.assert_output_contains("Unix 秒: 1700000000");
    h.pass("time", "1700000000 -> 2023-11-14 22:13:20 UTC");

    // datecalc
    let mut h = Harness::new("datecalc");
    h.assert_rendered("datecalc", "日期计算", "计算", "2026-04-23\n30");
    h.set_input("2026-04-23\n30", "2026-04-23\n2026-04-25");
    h.click("计算");
    h.assert_output_contains("相差天数：2 天");
    h.pass("datecalc", "2026-04-23 与 2026-04-25 相差 2 天");

    // cron
    let mut h = Harness::new("cron");
    h.assert_rendered("cron", "Cron 解析", "解析", "*/5 9-18 * * 1-5");
    h.set_input("*/5 9-18 * * 1-5", "*/5 9-18 * * 1-5");
    h.click("解析");
    h.assert_output_contains("分钟: 每 5 单位");
    h.assert_output_contains("小时: 9 到 18");
    h.assert_output_contains("星期: 1 到 5");
    h.pass("cron", "*/5 9-18 * * 1-5 解析出分钟/小时/星期范围");
}

/// 时间类工具的细分模式：毫秒/时区、非法日期告警恢复、日期加减/周数/错误恢复、Cron 错误恢复。
#[test]
fn ui_time_tool_modes() {
    // time：Unix 毫秒 + UTC+8，随后非法日期告警空态并切标准时间恢复
    let mut h = Harness::new("time");
    h.set_input("1700000000 或 2026-04-23 12:00:00", "1700000000000");
    h.choose_combo("自动识别", "Unix 毫秒");
    h.choose_combo("UTC", "UTC+8");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_contains("标准时间(秒): 2023-11-15 06:13:20");
    h.assert_output_contains("Unix 毫秒: 1700000000000");
    h.assert_output_contains("Unix 纳秒: 1700000000000000000");
    h.assert_text_contains("手动选择");
    h.choose_combo("Unix 毫秒", "标准时间");
    h.set_input("1700000000000", "2026-04-23");
    h.click("转换");
    h.assert_alert_contains("标准时间格式应为 YYYY-MM-DD HH:mm:ss 或带毫秒 .SSS");
    h.assert_empty_state();
    h.set_input("2026-04-23", "2026-04-23 12:00:00");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_contains("标准时间(秒): 2026-04-23 12:00:00");
    h.assert_output_contains("Unix 秒: 1776916800");
    h.assert_no_empty_state();
    h.pass("time", "毫秒+UTC+8 得 2023-11-15 06:13:20；非法日期告警空态后按 UTC+8 解析 2026-04-23 12:00:00 为 1776916800");

    // datecalc：天数加减、闰年日期加年、星期周数与非法日期恢复
    let mut h = Harness::new("datecalc");
    h.choose_combo("两日期相差天数", "日期加减（天）");
    h.set_unique_multiline("2026-04-23\n30");
    h.click("计算");
    h.assert_output_equals("结果日期：2026-05-23\n星期：星期六");
    h.choose_combo("日期加减（天）", "日期加减（年）");
    h.set_unique_multiline("2024-02-29\n1");
    h.click("计算");
    h.assert_output_equals("结果日期：2025-03-01\n星期：星期六");
    h.choose_combo("日期加减（年）", "星期与周数");
    h.set_unique_multiline("2026-13-01");
    h.click("计算");
    h.assert_alert_contains("无法解析日期：2026-13-01");
    h.assert_empty_state();
    h.set_unique_multiline("2026-04-23");
    h.click("计算");
    h.assert_no_alert();
    h.assert_output_equals("星期：星期四（Thursday）\nISO 周数：2026 年第 17 周\n月内周数：第 4 周");
    h.assert_no_empty_state();
    h.pass("datecalc", "2026-04-23+30 天得 2026-05-23；2024-02-29+1 年得 2025-03-01；2026-04-23 为第 17 周/月内第 4 周");

    // cron：段数错误告警后恢复逗号列表
    let mut h = Harness::new("cron");
    h.set_input("*/5 9-18 * * 1-5", "* * * *");
    h.click("解析");
    h.assert_alert_contains("Cron 暂支持 5 段格式：分 时 日 月 周");
    h.assert_empty_state();
    h.set_input("* * * *", "1,2 * * * *");
    h.click("解析");
    h.assert_no_alert();
    h.assert_output_contains("分钟: 1、2");
    h.assert_output_contains("小时: 每一单位");
    h.assert_no_empty_state();
    h.pass("cron", "4 段表达式告警空态；恢复 1,2 * * * * 解析为分钟 1、2");
}

// ===================== 网络、协议与接口 =====================

#[test]
fn ui_net_tools() {
    // ua
    let mut h = Harness::new("ua");
    h.assert_rendered(
        "ua",
        "User Agent 解析",
        "解析",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/120.0.0.0",
    );
    h.set_input(
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/120.0.0.0",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
    );
    h.click("解析");
    h.assert_output_contains("browser: Chrome/120.0.0.0");
    h.assert_output_contains("os: Windows");
    h.pass("ua", "Chrome/Windows UA 解析出 browser 与 os");

    // ip
    let mut h = Harness::new("ip");
    h.assert_rendered("ip", "IP 检查", "检查", "192.168.1.10/24");
    h.set_input("192.168.1.10/24", "192.168.1.10/24");
    h.click("检查");
    h.assert_output_contains("integer: 3232235786");
    h.assert_output_contains("hex: 0xC0A8010A");
    h.assert_output_contains("private: yes");
    h.pass("ip", "192.168.1.10/24 解析出整数、十六进制与内网标记");
}

/// 网络检查与摘要/HMAC/对称加解密细分项：错误恢复、算法切换、独立向量核对。
#[test]
fn ui_net_and_crypto_modes() {
    // IP：非法段告警空态后恢复公网地址
    let mut h = Harness::new("ip");
    h.set_input("192.168.1.10/24", "999.1.1.1");
    h.click("检查");
    h.assert_alert_contains("IPv4 每段必须在 0-255");
    h.assert_empty_state();
    h.set_input("999.1.1.1", "8.8.8.8");
    h.click("检查");
    h.assert_no_alert();
    h.assert_output_equals("ip: 8.8.8.8\ncidr: 32\ninteger: 134744072\nhex: 0x08080808\nprivate: no");
    h.assert_no_empty_state();
    h.pass("ip", "999.1.1.1 告警空态；8.8.8.8 得 integer 134744072 / hex 0x08080808 / private no");

    // Hash：SHA-256("abc") 已知向量
    let mut h = Harness::new("hash");
    h.choose_combo("MD5", "SHA-256");
    h.set_unique_multiline("abc");
    h.click("计算");
    h.assert_output_equals("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    h.assert_text_contains("算法：sha256");
    h.pass("hash", "SHA-256(abc) 与 FIPS 已知向量一致");

    // HMAC：RFC 4231 用例 2、格式错误告警空态与恢复
    let mut h = Harness::new("hmac");
    h.choose_combo("SHA-1", "SHA-256");
    h.set_unique_multiline("Jefe --- what do ya want for nothing?");
    h.click("计算");
    h.assert_no_alert();
    h.assert_output_equals("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    h.assert_text_contains("算法：SHA-256");
    h.set_unique_multiline("no separator");
    h.click("计算");
    h.assert_alert_contains("输入格式应为：secret --- message");
    h.assert_empty_state();
    h.set_unique_multiline("Jefe --- what do ya want for nothing?");
    h.click("计算");
    h.assert_no_alert();
    h.assert_output_equals("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843");
    h.assert_no_empty_state();
    h.pass("hmac", "HMAC-SHA256(Jefe, what do ya want for nothing?) 与 RFC 4231 用例 2 一致；格式错误恢复");

    // 对称加解密：DES-ECB + Hex 与 openssl 独立结果一致；key 长度错误告警恢复
    let mut h = Harness::new("crypto");
    h.choose_combo("AES", "DES");
    h.choose_combo("Base64", "Hex");
    h.set_input("明文或密文", "hello");
    h.set_input("16 / 24 / 32 字节（AES）或 8 字节（DES）", "12345678");
    h.assert_text_contains("目标 key 长度：8 字节");
    h.click("执行");
    h.assert_no_alert();
    h.assert_output_equals("ba16c6a0257125af");
    h.assert_text_contains("输入 5 字节，密文 8 字节，key 8 字节");
    h.choose_combo("加密", "解密");
    h.set_input("hello", "ba16c6a0257125af");
    h.click("执行");
    h.assert_no_alert();
    h.assert_output_equals("hello");
    h.assert_text_contains("密文格式：hex，密钥 8 字节");
    h.set_input("12345678", "abc");
    h.click_checkbox("自动调整 key");
    h.click("执行");
    h.assert_alert_contains("key 长度必须为 8 字节（UTF-8）");
    h.assert_empty_state();
    h.click_checkbox("自动调整 key");
    h.set_input("abc", "12345678");
    h.click("执行");
    h.assert_no_alert();
    h.assert_output_equals("hello");
    h.assert_no_empty_state();
    h.pass("crypto", "DES-ECB/PKCS7+Hex 加密 hello 得 openssl 一致的 ba16c6a0257125af；解密还原 hello；key 错误告警空态后恢复");
}

// ===================== 安全与加密 =====================

#[test]
fn ui_crypto_tools() {
    // hash
    let mut h = Harness::new("hash");
    h.assert_rendered("hash", "Hash 摘要", "计算", "输入要计算摘要的文本");
    h.set_input("输入要计算摘要的文本", "hello");
    h.click("计算");
    h.assert_output_contains("5d41402abc4b2a76b9719d911017c592");
    h.assert_text_contains("算法：md5");
    h.pass("hash", "hello 的 MD5 = 5d41402abc4b2a76b9719d911017c592");

    // hmac
    let mut h = Harness::new("hmac");
    h.assert_rendered("hmac", "HMAC", "计算", "secret --- message");
    h.set_input("secret --- message", "secret --- message");
    h.click("计算");
    h.assert_output_contains("0caf649feee4953d87bf903ac1176c45e028df16");
    h.assert_text_contains("算法：SHA-1");
    h.pass("hmac", "HMAC-SHA1(secret, message) 与 openssl 计算结果一致");

    // jwt：解析后切换到 HS256 签发
    let token = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature";
    let mut h = Harness::new("jwt");
    h.assert_rendered(
        "jwt",
        "JWT",
        "执行",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature",
    );
    h.set_input("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature", token);
    h.click("执行");
    h.assert_output_contains("Header:");
    h.assert_output_contains("\"sub\": \"1\"");
    h.assert_output_contains("Signature: signature");
    h.choose_combo("解析 token", "HS256 签发");
    h.set_input("secret", "test-secret");
    h.set_input(token, r#"{"sub":"1"}"#);
    h.click("执行");
    h.assert_text_contains("HS256 签名完成");
    let signed = h.outputs().into_iter().find(|o| o.starts_with("eyJ")).unwrap_or_default();
    assert_eq!(signed.split('.').count(), 3, "签发结果应为三段 JWT：{signed:?}");
    h.pass("jwt", "解析 token 出 Header/Payload/Signature；切到 HS256 签发得到三段 token");

    // crypto：AES-128-ECB 加密后切到解密模式还原
    let mut h = Harness::new("crypto");
    h.assert_rendered(
        "crypto",
        "对称加解密（AES / DES ECB + PKCS7）",
        "执行",
        "明文或密文",
    );
    h.set_input("明文或密文", "hello");
    h.set_input(
        "16 / 24 / 32 字节（AES）或 8 字节（DES）",
        "1234567890123456",
    );
    h.click("执行");
    h.assert_output_contains("67fHA+Z12z2jlwOLTBeCPA==");
    h.choose_combo("加密", "解密");
    h.set_input("hello", "67fHA+Z12z2jlwOLTBeCPA==");
    h.click("执行");
    h.assert_output_contains("hello");
    h.pass("crypto", "AES-128 ECB/PKCS7 加密 hello 与 openssl 一致；切解密模式还原 hello");

    // rsa：校验合成密钥，公钥加密后私钥解密
    let mut h = Harness::new("rsa");
    h.assert_rendered("rsa", "RSA-OAEP（SHA-256）", "加密", "-----BEGIN PUBLIC KEY-----");
    h.set_input("-----BEGIN PUBLIC KEY-----", TEST_RSA_PUBLIC_PEM);
    h.set_input("-----BEGIN PRIVATE KEY-----", TEST_RSA_PRIVATE_PEM);
    h.click("校验公钥");
    h.assert_text_contains("公钥 PEM 合法");
    h.click("校验私钥");
    h.assert_text_contains("私钥 PEM 合法");
    h.set_input("输入要加密的明文", "hello rsa");
    h.click("加密");
    let cipher = h
        .outputs()
        .into_iter()
        .find(|output| !output.is_empty())
        .expect("RSA 加密应产生密文");
    assert!(cipher.len() > 100, "RSA 密文长度异常：{}", cipher.len());
    h.assert_text_contains("OAEP(SHA-256) 加密完成");
    h.click("解密");
    h.assert_output_contains("hello rsa");
    h.pass("rsa", "合成密钥校验通过；明文 hello rsa 加密后解密还原");
}

// ===================== 图片与实时通信 =====================

/// 启动本进程内的 WebSocket 回显服务，收到文本回 `echo:<text>`。
fn start_loopback_echo() -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("绑定回环端口");
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("接受回环连接");
        drop(listener);
        let mut socket = tungstenite::accept(stream).expect("WebSocket 握手");
        loop {
            match socket.read() {
                Ok(tungstenite::Message::Text(text)) => {
                    let _ = socket.send(tungstenite::Message::text(format!("echo:{text}")));
                }
                Ok(tungstenite::Message::Close(_)) | Err(_) => break,
                Ok(_) => {}
            }
        }
    });
    (url, server)
}

#[test]
fn ui_media_tools() {
    // qrcode
    let mut h = Harness::new("qrcode");
    h.assert_rendered("qrcode", "二维码生成", "生成", "输入要编码到二维码的文本或网址");
    h.set_input("输入要编码到二维码的文本或网址", "hello");
    h.click("生成");
    h.assert_text_contains("模块数：21");
    h.assert_text_contains("二维码预览");
    assert!(
        h.nodes().iter().any(|node| node.role == Role::Image && node.label.as_deref() == Some("二维码预览")),
        "未渲染二维码预览图"
    );
    h.click("SVG 文本");
    h.assert_output_contains("<svg");
    h.pass("qrcode", "hello 生成 21 模块二维码，渲染预览图并展开 SVG 文本");

    // img-base64：1×1 PNG（70 字节）合成输入
    let png_base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let mut h = Harness::new("img-base64");
    h.assert_rendered("img-base64", "图片 Base64", "解析", "data:image/png;base64,iVBORw0KGgo...");
    h.set_input("data:image/png;base64,iVBORw0KGgo...", png_base64);
    h.click("解析");
    h.assert_output_contains("data:image/png;base64,");
    h.assert_text_contains("MIME：image/png");
    h.assert_text_contains("实际字节：70");
    h.pass("img-base64", "70 字节 1×1 PNG 解析出 data URI、MIME 与尺寸");

    // websocket：本进程回环服务
    let (url, server) = start_loopback_echo();
    let mut h = Harness::new("websocket");
    h.assert_rendered("websocket", "WebSocket 测试", "连接", "wss://echo.websocket.events");
    h.set_input("wss://echo.websocket.events", &url);
    h.click("连接");
    let mut connected = false;
    for _ in 0..100 {
        if h.all_text().contains("已连接") {
            connected = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        h.frame();
    }
    assert!(connected, "WebSocket 未在 2 秒内连接回环服务\n{}", h.dump());
    h.set_input("输入要发送的文本或 JSON", "hello ws");
    h.click("发送");
    let mut echoed = false;
    for _ in 0..100 {
        if h.outputs().iter().any(|output| output.contains("echo:hello ws")) {
            echoed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        h.frame();
    }
    assert!(echoed, "未收到回环回显 echo:hello ws，当前输出：{:?}", h.outputs());
    h.click("断开");
    let mut closed = false;
    for _ in 0..100 {
        h.frame();
        if h.outputs().iter().any(|output| output.contains("连接已关闭")) {
            closed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(closed, "未能断开并记录连接已关闭，当前输出：{:?}", h.outputs());
    server.join().expect("回显服务线程应正常退出");
    h.pass("websocket", "连接 127.0.0.1 回环服务，发送 hello ws 收到 echo:hello ws，随后断开并记录关闭");
}

/// 图片与实时通信细分项：Base64 告警恢复/纯 Base64 切换、二维码选项与空内容告警、WebSocket 地址本地校验。
#[test]
fn ui_media_options_and_feedback() {
    let png_base64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

    // 图片 Base64：非法输入告警空态后恢复，并验证只输出纯 Base64 开关
    let mut h = Harness::new("img-base64");
    h.set_unique_multiline("not base64!");
    h.click("解析");
    h.assert_alert_contains("无效的 Base64 格式");
    h.assert_empty_state();
    assert!(!h.has_image("图片预览"), "非法输入不应渲染预览图");
    h.set_unique_multiline(png_base64);
    h.click("解析");
    h.assert_no_alert();
    h.assert_output_equals(&format!("data:image/png;base64,{png_base64}"));
    h.assert_text_contains("MIME：image/png");
    h.assert_text_contains("尺寸：1×1");
    assert!(h.has_image("图片预览"), "合法 1×1 PNG 应渲染预览图");
    h.assert_no_empty_state();
    h.click_checkbox("只输出纯 Base64");
    h.click("解析");
    h.assert_output_equals(png_base64);
    h.pass("img-base64", "非法 Base64 告警空态后恢复；1×1 PNG 解析出 MIME/尺寸并切换纯 Base64");

    // 二维码：空内容告警 + H 容错/128 像素/红色前景选项
    let mut h = Harness::new("qrcode");
    h.click("生成");
    h.assert_alert_contains("请输入要编码到二维码的内容");
    assert!(!h.has_image("二维码预览"), "空内容不应渲染二维码预览");
    h.set_input("输入要编码到二维码的文本或网址", "hello");
    h.choose_combo("M 15%", "H 30%");
    h.set_input("256", "128");
    h.set_input("#000000", "#ff0000");
    h.click("生成");
    h.assert_no_alert();
    h.assert_text_contains("模块数：21，实际像素：113，输入 5 字节");
    h.assert_text_contains("容错等级 H 参考容量：数字 3057 / 字母数字 1852 / 字节 1273");
    assert!(h.has_image("二维码预览"), "生成后应渲染二维码预览图");
    h.click("SVG 文本");
    h.assert_output_contains("width=\"113\"");
    h.assert_output_contains("fill=\"#ff0000\"");
    h.assert_output_contains("fill=\"#ffffff\"");
    h.pass("qrcode", "空内容告警后恢复；hello 在 H 容错/128 像素/红色前景下为 21 模块、113 像素");

    // WebSocket：非法地址只在本地校验拦截，不发起连接
    let mut h = Harness::new("websocket");
    h.set_input("wss://echo.websocket.events", "http://example.com");
    h.click("连接");
    h.assert_alert_contains("WebSocket 地址必须以 ws:// 或 wss:// 开头");
    h.assert_text_contains("未连接");
    h.pass("websocket", "非法地址 http://example.com 被本地校验拦截并显示错误");
}

// ===================== 命令生成器 =====================

#[test]
fn ui_command_tools() {
    // git
    let mut h = Harness::new("git");
    h.assert_rendered("git", "Git 命令生成器", "生成", "feat: 新增工具");
    h.set_input("feat: 新增工具", "feat: test");
    h.click("生成");
    h.assert_output_contains("git commit -m 'feat: test'");
    h.pass("git", "commit 场景：feat: test -> git commit -m 'feat: test'");

    // docker
    let mut h = Harness::new("docker");
    h.assert_rendered("docker", "Docker 命令生成器", "生成", "nginx:alpine");
    h.set_input("nginx:alpine", "nginx:alpine");
    h.click_checkbox("-d 后台");
    h.click("生成");
    h.assert_output_contains("docker run -d nginx:alpine");
    h.pass("docker", "run 场景：镜像 nginx:alpine + -d 后台 -> docker run -d nginx:alpine");

    // docker-service
    let mut h = Harness::new("docker-service");
    h.assert_rendered("docker-service", "Docker Service 命令生成器", "生成", "nginx:alpine");
    h.set_input("nginx:alpine", "nginx:alpine");
    h.set_input("web", "web");
    h.click("生成");
    h.assert_output_contains("docker service create --name web nginx:alpine");
    h.pass("docker-service", "create 场景：nginx:alpine/web -> docker service create --name web nginx:alpine");

    // docker-swarm
    let mut h = Harness::new("docker-swarm");
    h.assert_rendered("docker-swarm", "Docker Swarm / Stack 命令生成器", "生成", "192.168.1.10");
    h.set_input("192.168.1.10", "192.168.1.10");
    h.click("生成");
    h.assert_output_contains("docker swarm init --advertise-addr 192.168.1.10");
    h.pass("docker-swarm", "swarm init 场景：--advertise-addr 192.168.1.10 -> docker swarm init");

    // nginx
    let mut h = Harness::new("nginx");
    h.assert_rendered("nginx", "Nginx 配置生成器", "生成配置", "example.com");
    h.set_input("example.com", "example.com");
    h.set_input("80", "80");
    h.click("生成配置");
    h.assert_output_contains("server_name example.com;");
    h.assert_output_contains("listen 80;");
    h.assert_output_contains("proxy_pass http://127.0.0.1:8080;");
    h.assert_text_contains("生成反向代理模板");
    h.pass("nginx", "reverseProxy 默认模板：server_name example.com、listen 80 生成反代配置");
}

/// 命令生成器的细分场景与选项：Git 分支操作/错误恢复、Docker build 参数、Nginx SPA 与非法 server_name 恢复。
#[test]
fn ui_command_generator_modes() {
    // Git branch：强删、缺新分支名告警空态、重命名恢复、远程列表
    let mut h = Harness::new("git");
    h.choose_combo("commit", "branch");
    h.choose_combo("create 创建", "delete 删除");
    h.set_input("feature/x", "feature/x");
    h.click_checkbox("force 强制删除");
    h.click("生成");
    h.assert_no_alert();
    h.assert_output_contains("git branch -D feature/x");
    h.assert_output_contains("删除分支 feature/x");
    h.assert_output_contains("强制删除分支会跳过未合并检查");
    h.assert_text_contains("已生成命令文本（不会自动执行）");

    h.choose_combo("delete 删除", "rename 重命名");
    h.click("生成");
    h.assert_alert_contains("新分支名称不能为空");
    h.assert_empty_state();
    h.set_input("feature/y", "feature/z");
    h.click("生成");
    h.assert_no_alert();
    h.assert_output_contains("git branch -m feature/x feature/z");
    h.assert_output_contains("重命名分支 feature/x -> feature/z");
    h.assert_no_empty_state();

    h.choose_combo("rename 重命名", "list 列表");
    h.click_checkbox("remote 只看远程");
    h.click("生成");
    h.assert_output_contains("git branch -r");
    h.assert_output_contains("列出远程分支");
    h.pass("git", "branch 强删/重命名/远程列表命令正确；缺少新分支名告警空态后恢复");

    // Docker build：缺构建路径告警空态后补齐 tag/platform/no-cache
    let mut h = Harness::new("docker");
    h.choose_combo("run", "build");
    h.click("生成");
    h.assert_alert_contains("构建路径不能为空");
    h.assert_empty_state();
    h.set_input(".", ".");
    h.set_input("myapp:latest", "myapp:latest");
    h.set_input("linux/amd64", "linux/amd64");
    h.click_checkbox("--no-cache");
    h.click("生成");
    h.assert_no_alert();
    h.assert_output_contains("docker build -t myapp:latest --no-cache --rm --platform linux/amd64 .");
    h.assert_output_contains("禁用缓存会拉长构建时间");
    h.assert_text_contains("已生成命令文本（不会自动执行）");
    h.assert_no_empty_state();
    h.pass("docker", "build 缺路径告警空态；补齐后组合 tag/no-cache/platform 生成完整命令");

    // Nginx SPA：自定义 root/server_name/listen，非法 server_name 告警空态后恢复
    let mut h = Harness::new("nginx");
    h.choose_combo("reverseProxy", "spa");
    h.set_input("example.com", "shop.example.com");
    h.set_input("80", "8080");
    h.set_input("/var/www/html", "/srv/app");
    h.click("生成配置");
    h.assert_no_alert();
    h.assert_output_contains("listen 8080;");
    h.assert_output_contains("server_name shop.example.com;");
    h.assert_output_contains("root /srv/app;");
    h.assert_output_contains("try_files $uri $uri/ /index.html;");
    h.assert_text_contains("生成 SPA 模板");
    h.assert_text_contains("提示：SPA 回退规则会把未知路径回退到 index.html");
    h.set_input("shop.example.com", "bad name");
    h.click("生成配置");
    h.assert_alert_contains("server_name 格式无效");
    h.assert_empty_state();
    h.set_input("bad name", "ok.example");
    h.click("生成配置");
    h.assert_no_alert();
    h.assert_output_contains("server_name ok.example;");
    h.assert_output_contains("root /srv/app;");
    h.assert_no_empty_state();
    h.pass("nginx", "SPA 模板自定义 root/server_name/listen 正确；非法 server_name 告警空态后恢复");
}

// ===================== cURL =====================

#[test]
fn ui_curl_tool() {
    let mut h = Harness::new("curl");
    h.assert_rendered(
        "curl",
        "cURL 解析与代码生成",
        "转换",
        r#"curl -X POST 'https://api.example.com/v1' -H 'Content-Type: application/json' -d '{"a":1}'"#,
    );
    h.set_input(
        r#"curl -X POST 'https://api.example.com/v1' -H 'Content-Type: application/json' -d '{"a":1}'"#,
        r#"curl -X POST 'https://api.example.com/v1' -H 'Content-Type: application/json' -d '{"a":1}'"#,
    );
    h.click("转换");
    h.assert_output_contains("fetch('https://api.example.com/v1', {");
    h.assert_output_contains("method: 'POST'");
    h.assert_output_contains("body: JSON.stringify({\"a\":1})");
    h.assert_text_contains("方法 POST · 请求头 1 个");
    h.pass("curl", "POST curl 命令 -> Fetch 代码（method/headers/body），状态显示方法 POST 与 1 个请求头");
}

/// cURL 细分项：Python requests 生成、仅解析结果输出、非法命令提示与恢复。
#[test]
fn ui_curl_languages_and_errors() {
    let mut h = Harness::new("curl");
    h.choose_combo("Fetch", "Python requests");
    let command = "curl 'https://api.example.com/v1' -H 'Accept: application/json'";
    h.set_input(
        r#"curl -X POST 'https://api.example.com/v1' -H 'Content-Type: application/json' -d '{"a":1}'"#,
        command,
    );
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_equals("import requests\n\nheaders = {\n    'Accept': 'application/json',\n}\n\nresponse = requests.get('https://api.example.com/v1', headers=headers)\n\nprint(response.status_code)\nprint(response.text)");
    h.assert_text_contains("方法 GET · 请求头 1 个");

    h.choose_combo("Python requests", "仅解析结果");
    h.click("转换");
    h.assert_no_alert();
    h.assert_output_equals("URL: https://api.example.com/v1\nMethod: GET\nHeaders (1):\n  Accept: application/json");

    h.set_unique_multiline("not a curl command");
    h.click("转换");
    h.assert_text_contains("解析失败：");
    h.assert_output_contains("Errors:");
    h.assert_no_alert();
    h.set_unique_multiline(command);
    h.click("转换");
    assert!(
        !h.all_text().contains("解析失败"),
        "恢复合法命令后不应保留解析失败提示\n{}",
        h.dump()
    );
    h.assert_output_equals("URL: https://api.example.com/v1\nMethod: GET\nHeaders (1):\n  Accept: application/json");
    h.pass("curl", "Python requests 生成 import requests/get 调用；仅解析输出 URL/Method/Headers；非法输入报解析失败并可恢复");
}

/// 主题跟随：同一工具在 CPUI 浅暗主题下输出一致，且背景/表面/细边框使用当前主题颜色。
#[test]
fn ui_theme_follows_light_and_dark() {
    let light_theme = Theme::light();
    let dark_theme = Theme::dark();
    let mut light = Harness::with_theme("json", Theme::light());
    let mut dark = Harness::with_theme("json", Theme::dark());
    light.set_unique_multiline("{\"a\":1}");
    light.click("执行");
    dark.set_unique_multiline("{\"a\":1}");
    dark.click("执行");
    assert_eq!(light.outputs(), dark.outputs(), "浅暗主题的输出文本应一致");
    assert_eq!(
        light.pixel_rgb(4, 4),
        theme_rgb(light_theme.background),
        "浅色画布背景应等于主题 background"
    );
    assert_eq!(
        dark.pixel_rgb(4, 4),
        theme_rgb(dark_theme.background),
        "深色画布背景应等于主题 background"
    );
    assert_ne!(
        theme_rgb(light_theme.background),
        theme_rgb(dark_theme.background),
        "浅暗主题背景色应不同"
    );
    assert!(
        dark.has_rgb(theme_rgb(dark_theme.surface)),
        "深色面板应使用主题 surface"
    );
    assert!(
        dark.has_rgb(theme_rgb(dark_theme.border)),
        "深色面板应使用主题细边框 border"
    );
    assert!(
        light.has_rgb(theme_rgb(light_theme.border)),
        "浅色面板应使用主题细边框 border"
    );
    let light_bg_pixels = light
        .target
        .snapshot()
        .pixels
        .iter()
        .filter(|pixel| **pixel & 0x00ff_ffff == theme_rgb(light_theme.background))
        .count();
    assert!(
        light_bg_pixels > light.target.snapshot().pixels.len() / 2,
        "浅色界面应以浅色 background 为主，实际 {light_bg_pixels}/{} 像素",
        light.target.snapshot().pixels.len()
    );
    light.pass("json", "浅暗主题画布跟随 background，面板使用 surface 与 border，输出文本保持一致");
}

// ===================== 覆盖对账 =====================

#[test]
fn ui_daily_calculator() {
    let mut h = Harness::new("calculator");
    h.set_input("(1.5 + 2) * 4 / 7", "(7 - 2) * 3 + 8 / 2");
    h.click("计算");
    h.assert_output_equals("19");
    h.click("复制结果");
    assert_eq!(h.clipboard.as_deref(), Some("19"));
    h.set_input("(7 - 2) * 3 + 8 / 2", "9/(2-2)");
    h.click("计算");
    h.assert_alert_contains("除数不能为零");
    h.assert_empty_state();
    h.pass("calculator", "括号、优先级、复制、除零后旧结果失效");
}

#[test]
fn ui_daily_timer() {
    let mut h = Harness::new("timer");
    h.set_input("例如 60", "0");
    h.click("开始");
    h.assert_alert_contains("大于零");
    h.set_input("0", "3661");
    h.assert_output_equals("01:01:01");
    h.click("开始");
    h.click("暂停");
    h.assert_text_contains("已暂停");
    h.click("继续");
    h.assert_text_contains("计时中");
    h.click("重置");
    h.assert_output_equals("01:01:01");
    h.set_input("3661", "1");
    h.click("开始");
    h.app.key = "calculator".into();
    h.frame();
    h.assert_heading("计算器");
    std::thread::sleep(std::time::Duration::from_secs(1));
    h.app.key = "timer".into();
    h.frame();
    h.assert_output_contains("00:00:00");
    h.assert_text_contains("倒计时结束");
    h.pass("timer", "无效时长、暂停、继续、重置及切页到期");
}

#[test]
fn ui_daily_translation() {
    let mut h = Harness::new("translate");
    h.click("翻译");
    h.assert_alert_contains("请先输入原文");
    h.set_unique_multiline("保留在本地");
    h.click("翻译选中内容");
    h.assert_alert_contains("请先在原文中选中");
    assert!(h.app.wb.review("translate").is_none());
    h.app.wb.translate_selection(Err("没有辅助功能权限".into()), cpui::Waker::new(|| {}));
    h.frame();
    h.assert_alert_contains("没有辅助功能权限");
    assert_eq!(h.editable_values(), ["保留在本地"]);
    h.pass("translate", "缺原文、无选区、无权限时保留输入，不生成复核草稿");
}

#[test]
#[ignore = "访问 Google 翻译，仅发送固定公开样例"]
fn ui_google_live_translation() {
    let mut h = Harness::new("translate");
    h.set_unique_multiline("Hello world");
    h.click("翻译");
    let start = std::time::Instant::now();
    while h.outputs().is_empty() && h.alerts().is_empty() && start.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(30));
        h.frame();
    }
    h.assert_no_alert();
    h.assert_output_equals("你好世界");
    h.click("复制译文");
    assert_eq!(h.clipboard.as_deref(), Some("你好世界"));
    h.pass("translate", "Google 在线翻译 Hello world、显示及复制");
}

fn _catalog_marker_placeholder() {}

struct SafetyFixtures {
    mcp_valid: String,
    mcp_invalid: String,
    skill_dir: String,
    skill_zip: String,
}

/// 写入仅含合成内容的只读检查样本，不触碰真实配置与用户目录。
fn safety_fixtures(tag: &str) -> SafetyFixtures {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("仓库根目录")
        .join("target/verification/phase13/fixtures")
        .join(tag);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let mcp_valid = root.join("mcp.json");
    std::fs::write(
        &mcp_valid,
        r#"{
  "mcpServers": {
    "docs": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
      "env": {"API_KEY": "ui-fixture-secret-value"},
      "description": "demo server"
    },
    "remote": {
      "type": "http",
      "url": "https://example.com/mcp",
      "headers": {"Authorization": "Bearer ui-fixture-header-value"}
    }
  }
}"#,
    )
    .unwrap();
    let mcp_invalid = root.join("bad.json");
    std::fs::write(&mcp_invalid, r#"{"mcpServers": {"demo": {"url": "ftp://bad"}}}"#).unwrap();
    let skill_dir = root.join("demo-skill");
    std::fs::create_dir_all(skill_dir.join("scripts")).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: 合成技能样本\n---\n\n# Demo\n",
    )
    .unwrap();
    std::fs::write(skill_dir.join("scripts/run.sh"), b"#!/bin/sh\necho hi\n").unwrap();
    std::fs::write(skill_dir.join(".env"), b"UI_FIXTURE_SECRET=hidden\n").unwrap();
    let skill_zip = root.join("bad.zip");
    std::fs::write(
        &skill_zip,
        stored_zip(&[
            ("SKILL.md", b"---\nname: demo-skill\ndescription: ok\n---\n"),
            ("../evil.txt", b"x"),
        ]),
    )
    .unwrap();
    SafetyFixtures {
        mcp_valid: mcp_valid.to_string_lossy().into_owned(),
        mcp_invalid: mcp_invalid.to_string_lossy().into_owned(),
        skill_dir: skill_dir.to_string_lossy().into_owned(),
        skill_zip: skill_zip.to_string_lossy().into_owned(),
    }
}

/// 构造只含 Stored 条目的最小 ZIP，供界面测试验证恶意路径拒绝。
fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let offset = out.len() as u32;
        let name = name.as_bytes();
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name);
    }
    let cd_offset = out.len() as u32;
    out.extend_from_slice(&central);
    let cd_size = out.len() as u32 - cd_offset;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn wait_for_ui(h: &mut Harness, predicate: impl Fn(&Harness) -> bool, what: &str) {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs() < 3 {
        if predicate(h) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
        h.frame();
    }
    assert!(predicate(h), "等待超时：{what}\n{}", h.dump());
}

#[test]
fn ui_safety_tools_validate_mcp_and_skill_readonly() {
    let fixtures = safety_fixtures("ui");

    let mut h = Harness::new("mcp-config");
    h.assert_rendered("mcp-config", "MCP 配置校验与转换", "校验并预览", "MCP 配置 JSON 文件路径");
    h.assert_empty_state();
    h.set_input("MCP 配置 JSON 文件路径", &fixtures.mcp_valid);
    h.click("校验并预览");
    wait_for_ui(
        &mut h,
        |h| h.outputs().len() == 2 && h.outputs()[0].contains("校验通过"),
        "MCP 合法配置异步校验",
    );
    h.assert_output_contains("校验通过：2 个服务");
    h.assert_output_contains("目标 Pi（mcp.json）");
    h.assert_output_contains("目标 Claude（--mcp-config）");
    h.assert_output_contains("目标 Codex（config.toml）");
    h.assert_output_contains("<保留原值>");
    assert!(!h.all_text().contains("ui-fixture-secret-value"));
    assert!(!h.all_text().contains("ui-fixture-header-value"));
    h.assert_no_alert();
    h.click("复制转换预览");
    assert!(h.clipboard.as_deref().is_some_and(|text| text.contains("mcpServers")));
    h.pass("mcp-config", "合成 JSON 校验通过，输出 Pi/Claude/Codex 预览且不显示 env/headers 原值");

    h.set_input(&fixtures.mcp_valid, &fixtures.mcp_invalid);
    h.click("校验并预览");
    wait_for_ui(
        &mut h,
        |h| h.outputs().len() == 2 && h.outputs()[0].contains("校验未通过"),
        "MCP 非法配置校验",
    );
    h.assert_output_contains("url：需要 http 或 https");
    h.assert_output_contains("未生成转换预览");
    h.assert_text_contains("结果见上方校验结果");
    assert!(!h.all_text().contains("ftp://bad"));
    h.pass("mcp-config", "无效 URL 给出精确字段错误且不生成预览");

    let mut h = Harness::new("skill-check");
    h.assert_rendered("skill-check", "技能包安全检查", "检查技能包", "技能目录或 ZIP 压缩包路径");
    h.assert_empty_state();
    h.set_input("技能目录或 ZIP 压缩包路径", &fixtures.skill_dir);
    h.click("检查技能包");
    wait_for_ui(
        &mut h,
        |h| h.outputs().len() == 1 && h.outputs()[0].contains("检查通过"),
        "技能目录只读检查",
    );
    h.assert_output_contains("类型：目录");
    h.assert_output_contains("Skill 名称：demo-skill");
    assert!(!h.all_text().contains("UI_FIXTURE_SECRET"));
    h.assert_no_alert();
    h.click("复制检查结果");
    assert!(h.clipboard.as_deref().is_some_and(|text| text.contains("检查通过")));
    h.pass("skill-check", "合成技能目录检查通过，不读取 .env 内容");

    h.set_input(&fixtures.skill_dir, &fixtures.skill_zip);
    h.click("检查技能包");
    wait_for_ui(
        &mut h,
        |h| h.outputs().len() == 1 && h.outputs()[0].contains("检查未通过"),
        "技能 ZIP 恶意路径拒绝",
    );
    h.assert_output_contains("路径穿越");
    h.pass("skill-check", "含 ../ 路径穿越的 ZIP 被拒绝");
}

#[test]
#[ignore = "生成 target/verification/phase13/tools-safety-{light,dark}.png 离屏截图"]
fn tools_safety_snapshot() {
    let fixtures = safety_fixtures("snapshot");
    let mut h = Harness::new("mcp-config");
    h.set_input("MCP 配置 JSON 文件路径", &fixtures.mcp_valid);
    h.click("校验并预览");
    wait_for_ui(
        &mut h,
        |h| h.outputs().len() == 2 && h.outputs()[0].contains("校验通过"),
        "MCP 截图数据准备",
    );
    h.app.key = "skill-check".into();
    h.frame();
    h.set_input("技能目录或 ZIP 压缩包路径", &fixtures.skill_dir);
    h.click("检查技能包");
    wait_for_ui(
        &mut h,
        |h| h.outputs().len() == 1 && h.outputs()[0].contains("检查通过"),
        "技能截图数据准备",
    );
    struct SafetySnapshotApp {
        wb: Workbench,
    }
    impl App for SafetySnapshotApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(760).h_fill().p(16).gap(24).children(|ui| {
                self.wb.ui(ui, "mcp-config");
                self.wb.ui(ui, "skill-check");
            });
        }
    }
    let mut app = SafetySnapshotApp { wb: std::mem::take(&mut h.app.wb) };
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("仓库根目录")
        .join("target/verification/phase13");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, mut theme) in [("light", Theme::light()), ("dark", Theme::dark())] {
        theme.motion = 0.0;
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(800.0, 1280.0, 1.0).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut app);
        }
        let snap = target.snapshot();
        let rgba: Vec<u8> = snap
            .pixels
            .iter()
            .flat_map(|pixel| {
                let [a, r, g, b] = pixel.to_be_bytes();
                [r, g, b, a]
            })
            .collect();
        let path = dir.join(format!("tools-safety-{name}.png"));
        std::fs::write(&path, cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
        println!("截图已写入 {}", path.display());
    }
}

#[test]
fn ui_verified_keys_cover_full_catalog() {
    let catalog: Vec<&str> = TOOLS.iter().map(|(key, _, _)| *key).collect();
    for key in &catalog {
        assert!(
            VERIFIED_UI_KEYS.contains(key),
            "工具 {key} 没有对应的界面驱动用例"
        );
    }
    for key in VERIFIED_UI_KEYS {
        assert!(
            catalog.contains(key),
            "界面驱动用例里的 {key} 不在 TOOLS 目录中"
        );
    }
    assert_eq!(catalog.len(), 50);
    log_line(&format!(
        "[UI-COVERAGE] catalog={} verified_keys={} all_matched=true\n",
        catalog.len(),
        VERIFIED_UI_KEYS.len()
    ));
}
