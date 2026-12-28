//! 三款本机 Agent 的标识与安装状态缓存。
//! 图标取自本机 Kettu 的 Agent 品牌标识，仅用于区分对应 Agent；商标归各自权利人，不声称自绘或官方授权。
use super::PROVIDERS;
use cpui::{Bitmap, IconName as Icon, IconSource, Ui};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

const ICONS: [(&str, &[u8]); 3] = [
    ("pi", include_bytes!("../../assets/agents/pi.png")),
    ("claude", include_bytes!("../../assets/agents/claude.png")),
    ("codex", include_bytes!("../../assets/agents/codex.png")),
];

fn bitmaps() -> &'static [Option<Bitmap>; 3] {
    static BITMAPS: OnceLock<[Option<Bitmap>; 3]> = OnceLock::new();
    BITMAPS.get_or_init(|| ICONS.map(|(_, bytes)| Bitmap::from_png(bytes).ok()))
}

/// 图标只解码一次；未知提供方返回 None，由调用方保留原通用图标。
pub(super) fn source(provider: &str) -> Option<IconSource> {
    let index = ICONS.iter().position(|(name, _)| *name == provider)?;
    bitmaps()[index].clone().map(IconSource::Bitmap)
}

/// 作为装饰图标绘制，文字或按钮标签已提供无障碍名称。
pub(super) fn show(ui: &mut Ui<'_>, provider: &str, size: f32) -> bool {
    let Some(IconSource::Bitmap(bitmap)) = source(provider) else {
        return false;
    };
    ui.image(&bitmap).size(size, size);
    true
}

/// 官方包中记录的安装方式，只在缺失时提示，不在应用内自动下载或执行。
pub(super) fn install_command(provider: &str) -> Option<&'static str> {
    match provider {
        "pi" => Some("curl -fsSL https://pi.dev/install.sh | sh"),
        "claude" => Some("npm install -g @anthropic-ai/claude-code"),
        "codex" => Some("curl -fsSL https://chatgpt.com/codex/install.sh | sh"),
        _ => None,
    }
}

/// 本机 Agent 可执行文件的检测结果；只在首次使用或用户显式刷新时探测磁盘。
#[derive(Default)]
pub(super) struct AgentPresence {
    checked: bool,
    paths: [Option<PathBuf>; 3],
}

impl AgentPresence {
    fn probe(&mut self, locate: impl Fn(&str) -> Option<PathBuf>) {
        self.paths = std::array::from_fn(|i| locate(PROVIDERS[i].0));
        self.checked = true;
    }

    pub(super) fn ensure(&mut self, locate: impl Fn(&str) -> Option<PathBuf>) {
        if !self.checked {
            self.probe(locate);
        }
    }

    pub(super) fn refresh(&mut self, locate: impl Fn(&str) -> Option<PathBuf>) {
        self.probe(locate);
    }

    pub(super) fn path(&self, provider: &str) -> Option<&Path> {
        let index = PROVIDERS.iter().position(|(id, _)| *id == provider)?;
        self.paths[index].as_deref()
    }

    #[cfg(test)]
    pub(super) fn installed(&self, provider: &str) -> bool {
        self.path(provider).is_some()
    }

    /// 供界面测试固定已安装或缺失状态，不访问真实文件系统。
    #[cfg(test)]
    pub(super) fn set_installed(&mut self, providers: &[&str]) {
        self.checked = true;
        self.paths = std::array::from_fn(|i| {
            let provider = PROVIDERS[i].0;
            providers.contains(&provider).then(|| PathBuf::from(format!("/测试/{provider}")))
        });
    }

    /// 触发当前 Agent 的状态文字，包含安装情况但不改变用户选择。
    pub(super) fn summary(&self, provider: &str) -> String {
        let name = PROVIDERS
            .iter()
            .find(|(id, _)| *id == provider)
            .map_or(provider, |(_, name)| *name);
        match self.path(provider) {
            Some(_) => format!("{name} · 已安装"),
            None => format!("{name} · 未安装，查看安装指引"),
        }
    }
}

/// 显示已安装路径，或给出可复制的安装命令；缺失时不会切换 Agent。
pub(super) fn availability(ui: &mut Ui<'_>, provider: &str, presence: &AgentPresence) {
    let t = ui.theme();
    match presence.path(provider) {
        Some(path) => {
            ui.row().w_fill().items_center().gap(6).children(|ui| {
                ui.icon(Icon::Success).size(14).text_color(t.success);
                ui.text("已安装").text_sm().text_color(t.success);
                let path = path.to_string_lossy();
                ui.text(path.as_ref())
                    .text_sm()
                    .muted()
                    .w_fill()
                    .truncate()
                    .tooltip(path.as_ref());
            });
        }
        None => {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.row().w_fill().items_center().gap(6).children(|ui| {
                    ui.icon(Icon::Warning).size(14).text_color(t.warning);
                    ui.text(format!("未安装：未找到本机 {provider} 命令"))
                        .text_sm()
                        .text_color(t.warning)
                        .w_fill();
                });
                if let Some(command) = install_command(provider) {
                    ui.text("安装命令（在终端运行后重新检测）：")
                        .text_sm()
                        .muted()
                        .w_fill();
                    ui.text(command)
                        .text_sm()
                        .mono()
                        .w_fill()
                        .selectable();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpui::{Context, Offscreen, Theme};

    #[test]
    fn agent_icons_decode_and_stay_distinct() {
        let mut seen = Vec::new();
        for (provider, _) in PROVIDERS {
            let IconSource::Bitmap(bitmap) = source(provider).unwrap_or_else(|| panic!("缺少 {provider} 图标")) else {
                panic!("{provider} 应为位图图标");
            };
            let (width, height) = bitmap.size();
            assert!(width > 0 && height > 0, "{provider} 图标尺寸");
            assert!(!seen.contains(&bitmap), "{provider} 图标不应与其他 Agent 相同");
            seen.push(bitmap);
        }
        assert!(source("unknown").is_none());
    }

    #[test]
    fn presence_probes_once_until_refreshed() {
        let calls = std::cell::Cell::new(0);
        let locate = |provider: &str| {
            calls.set(calls.get() + 1);
            (provider == "pi").then(|| PathBuf::from("/opt/homebrew/bin/pi"))
        };
        let mut presence = AgentPresence::default();
        presence.ensure(&locate);
        presence.ensure(&locate);
        assert_eq!(calls.get(), 3, "连续渲染不重复探测");
        assert!(presence.installed("pi"));
        assert!(!presence.installed("claude") && !presence.installed("codex"));
        assert_eq!(presence.path("pi"), Some(Path::new("/opt/homebrew/bin/pi")));
        presence.refresh(&locate);
        assert_eq!(calls.get(), 6, "显式刷新才重新探测");
    }

    #[test]
    fn summary_reports_installed_or_missing_without_switching_agents() {
        let mut presence = AgentPresence::default();
        presence.set_installed(&["pi"]);
        assert!(presence.summary("pi").contains("已安装"));
        assert!(presence.summary("claude").contains("未安装"));
        assert!(presence.installed("pi") && !presence.installed("claude"));
    }

    #[test]
    fn missing_agents_keep_official_install_commands() {
        for (provider, _) in PROVIDERS {
            let command = install_command(provider).expect("每个 Agent 都需要安装指引");
            assert!(!command.is_empty());
        }
        assert!(install_command("unknown").is_none());
    }

    struct AvailabilityApp {
        provider: &'static str,
        presence: AgentPresence,
        width: f32,
    }

    impl cpui::App for AvailabilityApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().w(self.width).p(16).gap(6).children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    assert!(show(ui, self.provider, 18.));
                    ui.text(PROVIDERS.iter().find(|(id, _)| *id == self.provider).unwrap().1)
                        .text_sm()
                        .font_semibold();
                });
                availability(ui, self.provider, &self.presence);
            });
        }
    }

    fn render(provider: &'static str, installed: &[&str], theme: Theme) -> Vec<String> {
        let mut presence = AgentPresence::default();
        presence.set_installed(installed);
        let mut ctx = Context::new(theme);
        let mut target = Offscreen::new(360., 320., 1.).unwrap();
        let mut app = AvailabilityApp { provider, presence, width: 360. };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let nodes: Vec<_> = ctx.accessibility().nodes.into_iter().map(|(_, n)| n).collect();
        for node in &nodes {
            if let Some(rect) = node.bounds() {
                assert!(
                    rect.x0 >= -1.5 && rect.x1 <= 361.5,
                    "{provider} 状态行越界：{node:?}"
                );
            }
        }
        nodes
            .iter()
            .filter_map(|n| n.value().or_else(|| n.label()).map(str::to_string))
            .collect()
    }

    #[test]
    fn availability_shows_installed_or_missing_in_both_themes_and_narrow_width() {
        for theme in [Theme::light(), Theme::dark()] {
            let installed = render("pi", &["pi"], theme.clone()).join("\n");
            assert!(installed.contains("已安装") && installed.contains("/测试/pi"));
            let missing = render("claude", &["pi"], theme).join("\n");
            assert!(missing.contains("未安装") && missing.contains("未找到本机 claude 命令"));
            assert!(missing.contains("npm install -g @anthropic-ai/claude-code"));
            assert!(!missing.contains("已安装"));
        }
        let command = render("codex", &[], Theme::light()).join("\n");
        assert!(command.contains("curl -fsSL https://chatgpt.com/codex/install.sh | sh"));
    }
}
