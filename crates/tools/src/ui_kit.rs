//! 工具台界面公共构件：工具页外框、输入/输出面板、状态提示、主次按钮与复核快照。
//!
//! 布局与配色统一走 CPUI 主题接口（`bg_surface` / `bordered` / `rounded_md` / `ring` / `muted`），
//! 因此宿主切换浅色或深色主题时工具详情自动跟随，不在工具内硬编码颜色。
//! 父级已提供约 760 宽度的自适应纵向滚动容器，这里只铺满宽度，不自己再套滚动容器，
//! 也不额外渲染第二份工具标题或卡片标题。

use cpui::{IconName, Ui};

/// 供 AI 复核草稿使用的输入 / 输出快照。
#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub input: String,
    pub output: String,
    pub extra: String,
}

/// 输出为空时展示的空态提示，避免只读空框让人误以为工具没有响应。
///
/// 文案不写「点击上方主操作按钮」这类指向界面位置的措辞：各工具主操作按钮的名称与位置不同，
/// 且 [`TextState::fail`] 出错时同样会清空输出，空态与错误告警上下相邻，
/// 指向点击的提示会与「执行失败」互相矛盾，这里只说明结果会出现在本区域。
pub const EMPTY_OUTPUT_HINT: &str = "暂无结果，执行后结果会显示在这里。";

/// 简单文本型工具的交互状态。
///
/// - `choice`：下拉选项下标，含义由各工具在界面里写明；
/// - `param`：附加参数（正则 flags、JSONPath 表达式、脱敏字段列表等）；
/// - `flag`：开关（大小写敏感、严格校验等）。
#[derive(Default)]
pub struct TextState {
    pub input: String,
    pub output: String,
    pub extra: String,
    pub error: Option<String>,
    pub choice: usize,
    pub param: String,
    pub flag: bool,
}

impl TextState {
    /// 导出当前状态用于复核草稿。
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            input: self.input.clone(),
            output: self.output.clone(),
            extra: self.extra.clone(),
        }
    }

    /// 记录错误：清空输出，避免旧结果误导。
    pub fn fail(&mut self, error: impl Into<String>) {
        self.output.clear();
        self.extra.clear();
        self.error = Some(error.into());
    }

    /// 记录成功结果。
    pub fn done(&mut self, output: impl Into<String>, extra: impl Into<String>) {
        self.output = output.into();
        self.extra = extra.into();
        self.error = None;
    }
}

/// 工具页统一外框：顶部工具标题 + 统一纵向间距。
///
/// 调用顺序：每个工具主体先调用本函数，再在 `body` 内按「操作控件 → 输入面板 → 输出面板 → 状态区」
/// 的顺序声明控件。标题保留 CPUI Heading 角色以维持无障碍层级，工具内不再叠加额外的页面主标题。
pub fn page(ui: &mut Ui<'_>, heading: &str, body: impl FnOnce(&mut Ui<'_>)) {
    ui.column().w_fill().gap(12).children(|ui| {
        ui.heading(heading);
        body(ui);
    });
}

/// 面板外框：1px 主题细边框、主题圆角、surface 背景与统一内边距，是输入 / 输出区域唯一的框。
///
/// 输入与输出都复用这一层，形成「工具标题 → 输入区 → 输出区 → 状态区」的层次；
/// 框内的输入控件用 `unframed()` 去掉自带边框与内边距，避免「框套框」，
/// 字段标签与正文因此左对齐在同一列。控件不再有自身边框后，键盘焦点靠外框的焦点环显示，
/// 所以这里用 `focus_within` 给外框加主题焦点环（CPUI 的 `unframed()` 要求调用方自行提供）。
fn panel(ui: &mut Ui<'_>, output: bool, body: impl FnOnce(&mut Ui<'_>)) {
    let theme = ui.theme();
    // 输出区略带主题色，和可编辑的原文区分开，不改变文字对比度层级。
    let background = if output {
        theme.surface.mix(theme.accent, if theme.is_dark() { 0.08 } else { 0.04 })
    } else {
        theme.surface
    };
    ui.column()
        .w_fill()
        .gap(8)
        .p(14)
        .bg(background)
        .bordered()
        .rounded_lg()
        .focus_within(|style| style.ring(3, theme.ring))
        .children(body);
}

/// 字段标签：小号半粗体弱化文字，只做区域标签，不占用 Heading 层级。
fn field_label(ui: &mut Ui<'_>, label: &str) {
    ui.text(label).text_sm().font_semibold().muted();
}

/// 单行输入面板：细线圆角表面 + 字段标签 + 输入框。
///
/// 失败路径：不涉及校验，值由调用工具在执行主操作时校验并通过 [`status`] 反馈错误。
pub fn input_line(ui: &mut Ui<'_>, label: &str, value: &mut String, placeholder: &str) {
    panel(ui, false, |ui| {
        field_label(ui, label);
        ui.text_input(value)
            .w_fill()
            .placeholder(placeholder)
            .unframed();
    });
}

/// 多行输入面板，等宽字体便于粘贴命令和结构化文本。
pub fn input_block(ui: &mut Ui<'_>, label: &str, value: &mut String, placeholder: &str, rows: u32) {
    panel(ui, false, |ui| {
        field_label(ui, label);
        ui.text_input(value)
            .w_fill()
            .multiline(rows)
            .mono()
            .placeholder(placeholder)
            .unframed();
    });
}

/// 只读输出面板：有结果时显示可选中复制的只读文本；无结果时显示带图标的空态提示。
///
/// 空字符串时不渲染只读文本域，避免无障碍树出现空的只读输入控件；
/// 调用方在出错时会先清空输出（[`TextState::fail`]），因此错误与空态不会同时出现旧结果。
/// 空态只占一行提示，不再额外套一层灰底框，与外框保持单层边界。
pub fn output_block(ui: &mut Ui<'_>, label: &str, value: &mut String, rows: u32) {
    panel(ui, true, |ui| {
        ui.text(label).text_sm().font_semibold();
        if value.is_empty() {
            let muted = ui.theme().muted_foreground;
            ui.row().w_fill().gap(6).items_center().children(|ui| {
                ui.icon(IconName::FileText).size(16).text_color(muted);
                ui.text(EMPTY_OUTPUT_HINT).text_sm().muted();
            });
        } else {
            ui.text_input(value)
                .w_fill()
                .multiline(rows)
                .mono()
                .read_only()
                .unframed();
        }
    });
}

/// 状态区：有错误时显示 danger 告警卡片，否则显示次要状态文本或统计信息。
///
/// 输入：`error` 为最近一次失败信息，`extra` 为成功后的附加说明；
/// 两者都为空时不渲染任何节点，保持工具详情简洁。
pub fn status(ui: &mut Ui<'_>, error: Option<&str>, extra: &str) {
    if let Some(message) = error {
        ui.alert(message).title("执行失败").danger();
    } else if !extra.is_empty() {
        ui.text(extra).text_sm().muted();
    }
}

/// 次操作按钮：点击后把文本写入剪贴板，并弹出「已复制」轻提示作为操作反馈；空文本时不渲染按钮，避免无效操作。
///
/// 复制成功没有界面变化时用户无法确认是否复制到，因此点击后用 `toast` 反馈一次；
/// 按钮文本仍是读屏名称，图标只是视觉附加。
pub fn copy_button(ui: &mut Ui<'_>, label: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    if ui.button(label).small().outline().icon(IconName::Copy).clicked() {
        ui.copy_text(text.to_string());
        ui.toast("已复制到剪贴板").success();
    }
}
