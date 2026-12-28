//! 四个资料页共用的 CPUI 界面构件：卡片、面板、标签、选中标记与空态。
//!
//! 颜色、圆角和间距全部取自 `ui.theme()`（CPUI 的明暗主题令牌），不写死色值：
//! - 卡片用 1px 细线 + `radius_lg` 圆角，去掉默认卡片重阴影，避免在宿主滚动列表里显得笨重；
//! - 选中项用主题强调色浅底与描边区分，悬停时改用 `border_strong`；
//! - 空态统一为虚线边框卡片，文字居中；页面不再重复渲染宿主 header 已有的模块标题。

use cpui::{Align, Container, Style, Theme, Tone, Ui};

/// 卡片/面板的公共外观：细线圆角、克制间距，选中时用主题强调色描边。
fn card_style(t: Theme, selected: bool) -> Style {
    Style::column()
        .p(t.spacing * 1.5)
        .gap(t.spacing * 0.5)
        .bg(if selected { t.surface.mix(t.accent, if t.is_dark() { 0.18 } else { 0.08 }) } else { t.surface })
        .border(1, if selected { t.border.mix(t.accent, 0.68) } else { t.border })
        .rounded(t.radius_lg)
}

/// 列表条目卡片：铺满宽度，保持选中与悬停描边反馈。
pub(crate) fn item_card<'u, 'a>(ui: &'u mut Ui<'a>, selected: bool) -> Container<'u, 'a> {
    let t = ui.theme();
    ui.container(card_style(t, selected).w_fill())
        .hover(move |style| style.border(1, if selected { t.accent } else { t.border_strong }))
}

/// 分组/分类/集合选择卡片：内容宽度，紧凑间距，与条目卡片同一套选中反馈。
pub(crate) fn chip_card<'u, 'a>(ui: &'u mut Ui<'a>, selected: bool) -> Container<'u, 'a> {
    let t = ui.theme();
    ui.container(card_style(t, selected).p(t.spacing).gap(t.spacing * 0.25))
        .hover(move |style| style.border(1, if selected { t.accent } else { t.border_strong }))
}

/// 表单/导入/详情等内联面板：铺满宽度，条目间留主题间距。
pub(crate) fn panel<'u, 'a>(ui: &'u mut Ui<'a>) -> Container<'u, 'a> {
    let t = ui.theme();
    ui.container(card_style(t, false).w_fill().gap(t.spacing))
}

/// 编辑与导入留在操作栏，窄窗时允许按钮整组换行。
pub(crate) fn toolbar<'u, 'a>(ui: &'u mut Ui<'a>) -> Container<'u, 'a> {
    ui.row().w_fill().items_center().flex_wrap().gap(8).px(12).py(10).bg_surface().rounded_lg()
}

/// 弹窗绑定具体对象，只有明确确认才把操作交给业务层。
pub(crate) fn confirm(ui: &mut Ui<'_>, id: &str, action: &str, consequence: &str) -> bool {
    let key = ("library", action, id);
    if ui.button(action).small().ghost().clicked() {
        ui.open_dialog(key);
    }
    ui.alert_dialog(key, format!("{action}？"))
        .description(consequence).cancel("取消").confirm(format!("确认{action}")).danger().confirmed()
}

/// 普通标签：中性色徽章，避免抢过主操作与状态标签。
pub(crate) fn tag(ui: &mut Ui<'_>, text: impl std::fmt::Display) {
    ui.badge(text);
}

/// 选中状态徽章：与选中卡片的强调色描边同色。
pub(crate) fn selected_badge(ui: &mut Ui<'_>) {
    ui.badge("已选中").primary();
}

/// HTTP 方法徽章：按语义取主题色，GET 用强调色、POST 用成功色、写操作用警告色、DELETE 用危险色。
pub(crate) fn method_badge(ui: &mut Ui<'_>, method: &str) {
    let tone = match method {
        "POST" => Tone::Success,
        "PUT" | "PATCH" => Tone::Warning,
        "DELETE" => Tone::Danger,
        "GET" | "HEAD" | "OPTIONS" => Tone::Accent,
        _ => Tone::Neutral,
    };
    ui.badge(method).tone(tone);
}

/// 空态反馈：虚线细边框卡片，标题与说明居中，明暗自适应。
pub(crate) fn empty_state(ui: &mut Ui<'_>, title: &str, description: &str) {
    let t = ui.theme();
    ui.container(
        Style::column()
            .w_fill()
            .items_center()
            .px(t.spacing * 2.0)
            .py(t.spacing * 4.0)
            .gap(t.spacing)
            .bg(t.surface.mix(t.background, 0.24))
            .border(1, t.border)
            .border_dashed()
            .rounded(t.radius_lg),
    )
    .children(|ui| {
        ui.text(title).font_semibold().text_align(Align::Center);
        ui.text(description)
            .text_sm()
            .muted()
            .text_align(Align::Center);
    });
}
