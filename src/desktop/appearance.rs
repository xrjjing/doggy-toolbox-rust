use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use cpui::{Appearance, BaseColor, Color, FileDialog, FileDialogOutcome, Theme};
use std::sync::mpsc;

// 与经常写入的导航偏好分开，只在更换时保存缩略图，不保存源路径或原图。
#[derive(Default)]
pub(super) struct PetImage {
    pub(super) image: Option<Bitmap>,
    pending: Option<mpsc::Receiver<Result<Bitmap, String>>>,
}

impl PetImage {
    const KEY: &str = "pet-image";
    const SIDE: u32 = 196;

    pub(super) fn load(db: &Connection) -> Result<Self, String> {
        let Some(data) = store::get::<Option<String>>(db, Self::KEY)? else { return Ok(Self::default()) };
        let bytes = STANDARD.decode(data).map_err(|_| "图片数据无效")?;
        let image = Bitmap::from_png(&bytes).map_err(|_| "图片格式无效")?;
        Ok(Self { image: Some(image), pending: None })
    }

    fn set(&mut self, db: &Connection, image: Option<Bitmap>) -> Result<(), String> {
        let data = image.as_ref().map(|b| STANDARD.encode(crate::images::encode(b)));
        store::put(db, Self::KEY, &data)?;
        self.image = image;
        Ok(())
    }

    pub(super) fn tick(&mut self, ui: &mut Ui<'_>, db: &Connection, notice: &mut String) {
        match ui.file_dialog_outcome(Self::KEY) {
            Some(FileDialogOutcome::Chosen([path])) => {
                let source = crate::images::Source::File(path.clone());
                let (tx, rx) = mpsc::channel();
                let waker = ui.waker();
                self.pending = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(source.load(Self::SIDE));
                    waker.wake();
                });
            }
            Some(FileDialogOutcome::Unavailable) => *notice = "无法打开图片选择窗口".into(),
            _ => {}
        }
        let Some(rx) = &self.pending else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("图片处理异常".into()),
        };
        self.pending = None;
        *notice = result.and_then(|b| self.set(db, Some(b))).err().unwrap_or_default();
    }

    fn controls(&mut self, ui: &mut Ui<'_>, db: &Connection, notice: &mut String) {
        ui.row().w_fill().items_center().gap(8).flex_wrap().children(|ui| {
            if self.pending.is_some() { ui.text("正在处理桌宠图片…").muted(); return; }
            if ui.button("更换桌宠图片").small().clicked() {
                ui.show_file_dialog(Self::KEY, FileDialog::open_file().title("更换桌宠图片").filter("图片", &["png", "jpg", "jpeg", "webp"]));
            }
            if self.image.is_some() && ui.button("恢复默认水豚").small().ghost().clicked() {
                *notice = self.set(db, None).err().unwrap_or_default();
                ui.request_repaint();
            }
            ui.text("静态图片，推荐透明 PNG").text_sm().muted();
        });
    }
}

// 位置与旧版 theme 下标保持一致，明暗两套强调色均满足对应底色对比度（>= 4.5:1）。
pub(super) const PALETTES: &[(&str, &str, u32, u32)] = &[
    ("晴空", "清爽蓝调", 0x0066cc, 0x5ea3ff),
    ("深夜", "静谧靛蓝", 0x3b4fd4, 0x8599ff),
    ("樱花", "柔和绯粉", 0xc21e5b, 0xff8ab6),
    ("松林", "沉稳墨绿", 0x0d7a53, 0x5bd4a5),
    ("紫藤", "淡雅暮紫", 0x6b32d6, 0xb89cff),
    ("琥珀", "温润焦糖", 0xa84b06, 0xffb366),
    ("霓虹", "清冽青蓝", 0x006f85, 0x38d9f0),
    ("星云", "微光紫罗兰", 0x912fa8, 0xd494ff),
    ("薄荷", "清透青绿", 0x007368, 0x42ddb0),
    ("暖杏猫猫", "奶油暖棕 · 首页插画", 0xa34017, 0xffb884),
    ("海风狗狗", "清透海蓝 · 首页插画", 0x0e5ca8, 0x8ac8ff),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mode { System, Light, Dark, Time }

const CAT: usize = 9;
const DOG: usize = 10;
const SCENES: [usize; 5] = [CAT, DOG, 3, 0, 1];

struct Portrait {
    rounded: Bitmap,
    wallpaper: Bitmap,
}

// 每个主题首次使用时只解码一次，原图随初始化结束释放。两张成品不放 ui.local，避免离页后重做。
fn portrait(index: usize) -> Option<&'static Portrait> {
    use std::sync::OnceLock;
    static CAT_IMAGE: OnceLock<Portrait> = OnceLock::new();
    static DOG_IMAGE: OnceLock<Portrait> = OnceLock::new();
    let (cache, bytes) = match index {
        CAT => (&CAT_IMAGE, &include_bytes!("../../assets/cat.jpg")[..]),
        DOG => (&DOG_IMAGE, &include_bytes!("../../assets/dog.jpg")[..]),
        _ => return None,
    };
    Some(cache.get_or_init(|| {
        // 沿用 CPUI 在 2 倍屏显示 44 / 108 时对 600 原图的中间采样尺寸，120% 界面缩放也不需放大。
        const AVATAR: u32 = 150;
        const WALLPAPER: u32 = 300;
        let image = Bitmap::from_jpeg(bytes).expect("内置主题图片损坏");
        let (w, h) = image.size();
        let scaled = |side| cpui_render::scale_rgba(image.rgba(), w, (0, 0, w, h), (side, side));
        let mut rgba = scaled(AVATAR);
        let r = AVATAR as f32 * 0.22;
        let far = AVATAR as f32 - r;
        for (y, row) in rgba.chunks_exact_mut(AVATAR as usize * 4).enumerate() {
            let py = y as f32 + 0.5;
            let dy = (r - py).max(0.).max(py - far);
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let px = x as f32 + 0.5;
                let dx = (r - px).max(0.).max(px - far);
                if dx > 0. && dy > 0. {
                    let dist = (dx * dx + dy * dy).sqrt() - r;
                    if dist > 0. {
                        let cov = (1. - dist).clamp(0., 1.);
                        pixel[3] = ((pixel[3] as f32) * cov) as u8;
                    }
                }
            }
        }
        let rounded = Bitmap::from_rgba(AVATAR, AVATAR, rgba).expect("圆角头像生成失败");

        let mut rgba = scaled(WALLPAPER);
        for row in rgba.chunks_exact_mut(WALLPAPER as usize * 4) {
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let nx = x as f32 / WALLPAPER as f32;
                let left = (nx * 3.4).min(1.);
                let right = ((1. - nx) * 5.0).min(1.);
                let d = left.min(right);
                pixel[3] = (255. * d * d * (3. - 2. * d)) as u8;
            }
        }
        let wallpaper = Bitmap::from_rgba(WALLPAPER, WALLPAPER, rgba).expect("渐变壁纸生成失败");
        Portrait { rounded, wallpaper }
    }))
}

fn rounded_portrait(index: usize) -> Option<&'static Bitmap> {
    Some(&portrait(index)?.rounded)
}

// 半透明磨砂侧栏：透出整窗壁纸/内置背景，同时保留石墨近黑或柔白基调与文字对比。
pub(super) fn sidebar_bg(t: Theme) -> Color {
    if t.is_dark() {
        Color::hex(0x0c0d0f).alpha(0.48)
    } else {
        t.surface.mix(t.background, 0.34).alpha(0.58)
    }
}

// 侧栏与内容区之间的 1px 细线：深色取石墨中灰 42% 不透明度，浅色沿用主题边框。
pub(super) fn sidebar_divider(t: Theme) -> Color {
    if t.is_dark() { Color::hex(0x585d64).alpha(0.42) } else { t.border.alpha(0.85) }
}

// 唯一面板表面算法：非毛玻璃（t.background.a >= 0.99）保持清晰实底；
// 毛玻璃下按 t.background.a（1=偏实色，0=高透）平滑过渡，浅色保底 0.64 / 深色保底 0.56，
// 让高透状态既有玻璃通透感，又不被窗外杂色文字打穿，且不回调 desktop::panel_surface 避免循环引用。
pub(super) fn frosted_surface(t: Theme) -> Color {
    let dark = t.is_dark();
    let solid = if dark { 0.94 } else { 0.96 };
    let cover = t.background.a.clamp(0., 1.);
    if cover >= 0.99 {
        return t.surface.alpha(solid);
    }
    let frost = 1. - cover;
    let floor = if dark { 0.56 } else { 0.64 };
    // 浅色略向纯白提亮增强清透，深色保持 Graphite 中性石墨（不发灰不染蓝）。
    let base = if dark {
        t.surface.mix(t.background, 0.24 * frost)
    } else {
        t.surface.mix(Color::hex(0xffffff), 0.26 * frost)
    };
    base.alpha(floor + (solid - floor) * cover)
}

// 唯一玻璃边框算法：磨砂态没有外投影（避免 cpui 阴影四角方块伪影），
// 由清晰高对比玻璃切面边框承担卡片与底部的分离层次。
pub(super) fn frosted_border(t: Theme) -> Color {
    let cover = t.background.a.clamp(0., 1.);
    let frost = 1. - cover;
    if t.is_dark() {
        // 石墨卡片细边：实色与毛玻璃态都用 #585d64 半透明细线，高透时略增强可见度，维持分层而不压过正文。
        Color::hex(0x585d64).alpha(0.48 + 0.12 * frost)
    } else if cover >= 0.99 {
        t.border
    } else {
        t.border.mix(Color::hex(0xffffff), 0.34 * frost).alpha(0.86 + 0.10 * frost)
    }
}

// 唯一面板投影算法：
// 关键约束（cpui 0.4.3 paint.rs:611 + cpui-render canvas.rs:1304）：
// cpui 对任何带 shadow 的圆角框都会用矩形 Covered 跳过中间区域、只在四个 r×r 角盒处绘制阴影，
// 当面板背景半透明（a < 1.0）时，四个角盒里的阴影会直接透过圆角内部显出 4 个暗色小方块。
// 因此毛玻璃态（t.background.a < 0.99）必须将投影 alpha 归零，交由 frosted_border 表现玻璃层次；
// 非毛玻璃态下浅色（0.05）也保持克制、深色同样收轻避免四角色块。
pub(super) fn frosted_shadow(t: Theme) -> Color {
    let cover = t.background.a.clamp(0., 1.);
    if cover < 0.99 {
        return t.shadow.alpha(0.);
    }
    let alpha = if t.is_dark() { 0.0 } else { 0.05 };
    t.shadow.alpha(alpha)
}

impl Preferences {
    pub(super) const MIN_FONT_SIZE: u8 = 12;
    pub(super) const MAX_FONT_SIZE: u8 = 28;
    pub(super) const DEFAULT_FONT_SIZE: u8 = 14;
    pub(super) const MIN_LINE_SPACING: f32 = 1.2;
    pub(super) const MAX_LINE_SPACING: f32 = 2.2;
    pub(super) const LINE_SPACING_STEP: f32 = 0.1;
    pub(super) const DEFAULT_LINE_SPACING: f32 = super::DEFAULT_LINE_SPACING;

    pub(super) fn sidebar_image<'a>(&self, brand: &'a Bitmap) -> &'a Bitmap {
        rounded_portrait(self.theme).unwrap_or(brand)
    }

    // 仅在首页铺图，左右柔化进主题底色，分类信息始终位于左侧高对比实色区。
    pub(super) fn home_wallpaper(&self, ui: &mut Ui<'_>, category: &str) -> bool {
        let Some(image) = portrait(self.theme) else { return false };
        let t = ui.theme();
        let compact = ui.window_size().1 < 680. || ui.window_size().0 < 990.;
        let height = if compact { 82 } else { 108 };
        let count = TOOLS.iter().filter(|item| category.is_empty() || item.2 == category).count();
        let active_group = if category.is_empty() { "全部分类" } else { category };
        let frosted = t.background.a < 0.99;
        let bg = if frosted {
            let base = frosted_surface(t);
            base.mix(t.muted, if t.is_dark() { 0.26 } else { 0.20 }).alpha(base.a)
        } else {
            t.surface.mix(t.muted, if t.is_dark() { 0.45 } else { 0.35 })
        };
        let border = frosted_border(t).mix(t.accent, if t.is_dark() { 0.18 } else { 0.14 });
        let photo_opacity = if frosted {
            if t.is_dark() { 0.74 } else { 0.88 }
        } else if t.is_dark() {
            0.86
        } else {
            0.96
        };
        ui.row().w_fill().h(height).items_center().rounded(14).overflow_hidden()
            .bg(bg).border(1, border)
            .shadow(14, 3, frosted_shadow(t))
            .children(|ui| {
                ui.column().absolute().top(0).right(if compact { 8 } else { 24 })
                    .opacity(photo_opacity).children(|ui| {
                        ui.image(&image.wallpaper).size(height, height).alt(PALETTES[self.theme].0);
                    });
                ui.column().px(if compact { 16 } else { 22 }).gap(4).children(|ui| {
                    ui.row().items_center().gap(8).children(|ui| {
                        ui.text(label("home")).font_semibold().text_size(if compact { 22 } else { 26 });
                        ui.row().px(8).py(2).rounded_full()
                            .bg(t.accent.alpha(if t.is_dark() { 0.18 } else { 0.11 }))
                            .children(|ui| {
                                ui.text(PALETTES[self.theme].0).text_size(11).font_semibold().text_color(t.accent);
                            });
                    });
                    ui.text(format!("{active_group} · {count} 个工具")).text_sm().text_color(t.muted_foreground);
                });
            });
        true
    }
    pub(super) fn transparency(&self) -> u8 {
        self.glass_transparency.unwrap_or(55).min(100)
    }

    pub(super) fn wallpaper_strength(&self) -> u8 {
        self.wallpaper_strength.unwrap_or(super::wallpaper::DEFAULT_STRENGTH).min(100)
    }

    pub(super) fn wallpaper_blur(&self) -> u8 {
        self.wallpaper_blur.unwrap_or(super::wallpaper::DEFAULT_BLUR).min(super::wallpaper::MAX_BLUR)
    }

    pub(super) fn normalize(&mut self) {
        self.wallpaper_strength = self.wallpaper_strength.map(|v| v.min(100));
        self.wallpaper_blur = self.wallpaper_blur.map(|v| v.min(super::wallpaper::MAX_BLUR));
        if self.theme >= PALETTES.len() { self.theme = 0; }
        self.zoom = self.zoom.min(ZOOM_PERCENT.len() - 1);
        // 旧偏好缺失字号字段时为 0，回退默认 14；超出范围的旧值夹紧到 12..=28。
        self.font_size = if self.font_size == 0 {
            Self::DEFAULT_FONT_SIZE
        } else {
            self.font_size.clamp(Self::MIN_FONT_SIZE, Self::MAX_FONT_SIZE)
        };
        if !(Self::MIN_LINE_SPACING..=Self::MAX_LINE_SPACING).contains(&self.line_spacing) {
            self.line_spacing = if self.line_spacing > 0. {
                self.line_spacing.clamp(Self::MIN_LINE_SPACING, Self::MAX_LINE_SPACING)
            } else {
                Self::DEFAULT_LINE_SPACING
            };
        }
        // 旧偏好缺失时默认标准档；异常下标夹回最后一档。
        self.sidebar_density = self.sidebar_density.min(super::SIDEBAR_DENSITIES.len() - 1);
        // 旧偏好缺失时默认智能；非法下标统一回退智能，不落到手动。
        if self.follow_mode >= super::FOLLOW_MODES.len() { self.follow_mode = super::FOLLOW_MODE_DEFAULT; }
        // 未知 ID 与非法/保留组合在加载时剔除并回退默认；有效值规整为 CPUI 的规范写法。
        self.shortcuts.retain(|id, text| {
            if !SHORTCUT_BINDINGS.iter().any(|binding| binding.id == id.as_str()) {
                return false;
            }
            match parse_shortcut_text(text.as_str()) {
                Some(shortcut) => {
                    *text = shortcut.to_text().unwrap_or_default();
                    true
                }
                None => false,
            }
        });
        // 旧偏好只存了配色，首次读取时按原有的深浅模式展开，之后两项独立切换。
        self.mode.get_or_insert(if matches!(self.theme, 1 | 6..=8) { Mode::Dark } else { Mode::Light });
    }

    fn palette(&self, dark: bool) -> Theme {
        let (_, _, light_ink, dark_ink) = PALETTES[self.theme];
        let accent = Color::hex(if dark { dark_ink } else { light_ink });
        let base = if dark { Theme::dark() } else { Theme::light() };
        let mut t = base.with_base_color(BaseColor::Neutral)
            .with_accent(accent)
            .with_font_size(self.font_size as f32).with_radius(8.);
        // 深色统一用 Graphite 中性石墨底色，主题色只用于强调和插画。
        t.background = Color::hex(if dark { 0x121315 } else { 0xe5efe9 });
        t.surface = Color::hex(if dark { 0x1f2225 } else { 0xfefefe });
        t.muted = Color::hex(if dark { 0x181b1e } else { 0xebf1ee });
        t.secondary = Color::hex(if dark { 0x24272b } else { 0xe1ebe6 });
        t.foreground = Color::hex(if dark { 0xf0f2f3 } else { 0x1a211e });
        t.muted_foreground = Color::hex(if dark { 0xbec2c7 } else { 0x5c6963 });
        t.border = Color::hex(if dark { 0x2a2d31 } else { 0xd2dfd8 });
        t.border_strong = Color::hex(if dark { 0x585d64 } else { 0xb5c9be });
        t.switch_thumb_off = Color::hex(0xffffff);
        t.shadow = Color::hex(0x000000).alpha(if dark { 0.34 } else { 0.08 });
        t.radius_sm = 5.;
        t.radius = 8.;
        t.radius_lg = 12.;
        t.control_height_sm = 26.;
        t.control_height = 32.;
        t.control_height_lg = 38.;
        t.row_height = 30.;
        if !dark && matches!(self.theme, CAT | DOG | 0 | 1) {
            let [background, surface, muted, secondary, border, strong, text, muted_text] = match self.theme {
                CAT => [0xfdf5ec, 0xfffdf9, 0xf5e5d5, 0xedd7c2, 0xe8d0bc, 0xd1b096, 0x351e16, 0x735042],
                DOG => [0xf0f6fc, 0xfdfeff, 0xe0eefb, 0xd2e5f8, 0xc7dcef, 0xa2c1df, 0x13273d, 0x496582],
                _ => [0xf3f4f6, 0xffffff, 0xebeef1, 0xe2e6eb, 0xd6dae0, 0xb5bbc3, 0x202124, 0x5a6068],
            };
            t.background = Color::hex(background);
            t.surface = Color::hex(surface);
            t.muted = Color::hex(muted);
            t.secondary = Color::hex(secondary);
            t.border = Color::hex(border);
            t.border_strong = Color::hex(strong);
            t.foreground = Color::hex(text);
            t.muted_foreground = Color::hex(muted_text);
        }
        t.motion = if self.reduce_motion { 0. } else { 0.14 };
        t
    }
}

type FontChoices = Vec<(&'static str, &'static str)>;

// 首次枚举会读取字体文件，放在后台；界面与等宽选择器共享同一份系统清单。
fn font_lists() -> Option<&'static [FontChoices; 2]> {
    use std::sync::{Once, OnceLock};
    static START: Once = Once::new();
    static LISTS: OnceLock<[FontChoices; 2]> = OnceLock::new();
    START.call_once(|| {
        std::thread::spawn(|| {
            let mut all = vec![("", "系统默认")];
            let mut mono = all.clone();
            for family in cpui_render::installed_fonts() {
                let name = family.name.as_str();
                all.push((name, name));
                if family.monospaced { mono.push((name, name)); }
            }
            let _ = LISTS.set([all, mono]);
        });
    });
    LISTS.get()
}

fn font_settings(ui: &mut Ui<'_>, p: &mut Preferences, lists: Option<&[FontChoices; 2]>) {
    // 字体加载态只有占位文本，就绪后多出两行容器；按 key 隔离，避免后续兄弟控件 Id 整体平移。
    ui.key("font-choices", |ui| {
        let Some([all, mono]) = lists else {
            ui.text("正在读取系统字体…").muted().text_sm();
            ui.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        for (label, font, list) in [("界面字体", &mut p.font, all), ("代码字体", &mut p.mono_font, mono)] {
            ui.row().w_fill().items_center().gap(12).children(|ui| {
                ui.text(label).font_semibold().w(96);
                let mut chosen = font.as_str();
                if ui.combobox(&mut chosen, list).aria_label(label).placeholder("字体不可用，使用系统默认").w_fill().changed() {
                    *font = chosen.to_owned();
                }
            });
        }
    });
    ui.row().w_fill().items_center().gap(12).flex_wrap().children(|ui| {
        ui.text("正文字号").font_semibold().w(112);
        ui.row().items_center().gap(4).children(|ui| {
            if ui.button("减小正文字号").icon(Icon::Minus).icon_only().small().outline()
                .aria_label("减小正文字号").tooltip("减小正文字号")
                .disabled(p.font_size <= Preferences::MIN_FONT_SIZE)
                .clicked()
            {
                p.font_size = p.font_size.saturating_sub(1).max(Preferences::MIN_FONT_SIZE);
            }
            ui.text(format!("{} pt", p.font_size)).w(72).text_align(cpui::Align::Center).tabular_nums(true);
            if ui.button("增大正文字号").icon(Icon::Plus).icon_only().small().outline()
                .aria_label("增大正文字号").tooltip("增大正文字号")
                .disabled(p.font_size >= Preferences::MAX_FONT_SIZE)
                .clicked()
            {
                p.font_size = (p.font_size + 1).min(Preferences::MAX_FONT_SIZE);
            }
        });
    });
    ui.column().w_fill().gap(6).children(|ui| {
        ui.text("会话列表密度").font_semibold();
        ui.segmented(&mut p.sidebar_density).aria_label("会话列表密度").children(|g| {
            for (i, label) in ["紧凑", "标准", "舒适"].into_iter().enumerate() {
                g.item(i, label);
            }
        });
    });
    ui.row().w_fill().items_center().gap(12).flex_wrap().children(|ui| {
        ui.text("行距").font_semibold().w(112);
        ui.row().items_center().gap(4).children(|ui| {
            let min = Preferences::MIN_LINE_SPACING + 0.001;
            let max = Preferences::MAX_LINE_SPACING - 0.001;
            if ui.button("减小行距").icon(Icon::Minus).icon_only().small().outline()
                .aria_label("减小行距").tooltip("减小行距")
                .disabled(p.line_spacing <= min)
                .clicked()
            {
                p.line_spacing = ((p.line_spacing - Preferences::LINE_SPACING_STEP) * 100.).round() / 100.;
                p.line_spacing = p.line_spacing.max(Preferences::MIN_LINE_SPACING);
            }
            ui.text(format!("{:.2}", p.line_spacing)).w(72).text_align(cpui::Align::Center).tabular_nums(true);
            if ui.button("增大行距").icon(Icon::Plus).icon_only().small().outline()
                .aria_label("增大行距").tooltip("增大行距")
                .disabled(p.line_spacing >= max)
                .clicked()
            {
                p.line_spacing = ((p.line_spacing + Preferences::LINE_SPACING_STEP) * 100.).round() / 100.;
                p.line_spacing = p.line_spacing.min(Preferences::MAX_LINE_SPACING);
            }
        });
    });
}

impl Desktop {
    pub fn fonts(&self) -> cpui::FontSet {
        let mut fonts = cpui::FontSet::default();
        for (name, stack) in [(&self.prefs.font, &mut fonts.ui), (&self.prefs.mono_font, &mut fonts.mono)] {
            if !name.is_empty() { stack.push(cpui::FontSpec::Name(name.clone())); }
        }
        fonts
    }

    pub fn themes(&self) -> (Theme, Theme) {
        super::set_line_spacing(self.prefs.line_spacing);
        super::set_sidebar_density(self.prefs.sidebar_density);
        super::set_follow_mode(self.prefs.follow_mode);
        super::set_shortcuts(&self.prefs.shortcuts);
        (self.prefs.palette(false), self.prefs.palette(true))
    }

    // 由 CPUI 同时更新内容区和原生标题栏，跟随系统时不锁定窗口外观。
    pub fn appearance(&self) -> Appearance {
        match self.prefs.mode {
            Some(Mode::Light) => Appearance::Light,
            Some(Mode::Time) => sun::Sky::now().appearance(),
            Some(Mode::Dark) => Appearance::Dark,
            _ => Appearance::System,
        }
    }

    pub(super) fn apply(&self, ui: &mut Ui<'_>) {
        let (light, dark) = self.themes();
        // 明暗色直接切换，避免文字和底色同时渐变到近似灰色，再恢复控件自身的动效。
        ui.set_themes(Theme { motion: 0., ..light }, Theme { motion: 0., ..dark });
        ui.set_appearance(self.appearance());
        ui.set_themes(light, dark);
        ui.set_zoom(self.zoom());
    }

    pub(super) fn settings(&mut self, ui: &mut Ui<'_>, db: &Connection) {
        ui.tabs(&mut self.ai_settings, &[(false, "界面外观"), (true, "AI 助手")]).line();
        if self.ai_settings {
            self.shortcut_capture = None;
            self.ai.assistant.options(ui, db);
            self.diagnostic_section(ui, db);
            return;
        }
        let t = ui.theme();
        let compact = ui.window_size().0 < 900.;
        let p = &mut self.prefs;
        let before = (p.mode, p.theme, p.zoom, p.glass, p.glass_transparency, p.reduce_motion, p.hide_pet, p.shortcuts.clone(), (p.font_size, p.line_spacing, p.sidebar_density, p.follow_mode, p.font.clone(), p.mono_font.clone(), p.wallpaper_strength, p.wallpaper_blur));

        // 分组 1：外观与主题
        setting_section(ui, "外观", "选择背景，浅色和深色可以独立切换。", |ui| {
            ui.row().w_fill().items_center().gap(12).flex_wrap().children(|ui| {
                ui.column().w_fill().gap(1).children(|ui| {
                    ui.text("显示模式").font_semibold();
                    if p.mode == Some(Mode::Time) {
                        ui.text(format!("{} · 天色随本地时间变化", sun::Sky::now().name)).text_sm().muted().w_fill();
                    } else {
                        ui.text("可随系统或本地时间变化。").text_sm().muted().w_fill();
                    }
                });
                ui.segmented(&mut p.mode).aria_label("显示模式").children(|group| {
                    group.item(Some(Mode::System), "跟随系统").icon(Icon::Monitor);
                    group.item(Some(Mode::Time), "随时间").icon(Icon::Clock);
                    group.item(Some(Mode::Light), "浅色").icon(Icon::Sun);
                    group.item(Some(Mode::Dark), "深色").icon(Icon::Moon);
                });
            });
            ui.separator();
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("插画主题").font_semibold();
                ui.grid_cols(if compact { 3 } else { 5 }).w_fill().gap(8).children(|ui| {
                    for i in SCENES {
                        let (name, _, light, dark) = PALETTES[i];
                        let ink = Color::hex(if t.is_dark() { dark } else { light });
                        let selected = p.theme == i;
                        let preview = ui.local(("scene-preview", i, t.is_dark()), || backdrop::preview(i, t.is_dark()));
                        let (pressed, card) = ui.column().w_fill().gap(2).p(4).rounded(10)
                            .bg(if selected { ink.alpha(0.12) } else { t.muted.alpha(0.55) })
                            .border(1, if selected { ink } else { t.border })
                            .hover(|s| s.bg(ink.alpha(0.14)))
                            .children_with_response(|ui| {
                                ui.image(&preview).size(cpui::Sizing::FILL, 70);
                                let mut button = ui.button(name).ghost().small().w_fill()
                                    .aria_description(if selected { "当前壁纸主题" } else { "切换壁纸主题" });
                                if selected { button = button.icon(Icon::Check); }
                                button.clicked()
                            });
                        if card.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                        if pressed || card.clicked() { p.theme = i; }
                    }
                });
            });
            ui.separator();
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("壁纸").font_semibold();
                self.wallpaper.controls(ui, db, &mut self.notice);
                let (saved_strength, saved_blur) = (p.wallpaper_strength(), p.wallpaper_blur());
                let (mut strength, mut blur) = self.wallpaper_preview.unwrap_or((saved_strength, saved_blur));
                let mut changed = false;
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.text("壁纸强度").font_semibold().w(96);
                    changed |= ui.slider(&mut strength, 0..=100).aria_label("壁纸强度").min_h(28).changed();
                    ui.text(format!("{strength}%")).w(48);
                });
                ui.row().w_fill().items_center().gap(12).children(|ui| {
                    ui.text("壁纸模糊").font_semibold().w(96);
                    changed |= ui.slider(&mut blur, 0..=super::wallpaper::MAX_BLUR).aria_label("壁纸模糊").min_h(28).changed();
                    ui.text(format!("{blur}")).w(48);
                });
                // 拖动时只预览模糊与强度，松开后才写入偏好，避免每帧落库。
                if changed || self.wallpaper_preview.is_some() {
                    self.wallpaper_preview = ui.input().down.then_some((strength, blur));
                    if self.wallpaper_preview.is_none() {
                        p.wallpaper_strength = Some(strength);
                        p.wallpaper_blur = Some(blur);
                    }
                    if changed { ui.request_repaint(); }
                }
            });
            #[cfg(target_os = "macos")]
            {
                ui.separator();
                setting_switch(
                    ui,
                    "全窗口毛玻璃",
                    "启用系统原生磨砂并叠加预虚化插画，保留景深与文字清晰。",
                    &mut p.glass,
                );
                if p.glass {
                    ui.row().w_fill().items_center().gap(12).children(|ui| {
                        ui.text("磨砂透明度").font_semibold();
                        let mut amount = self.glass_preview.unwrap_or_else(|| p.transparency());
                        let changed = ui.slider(&mut amount, 0..=100).aria_label("磨砂透明度").min_h(28).changed();
                        ui.text(format!("{amount}%")).w(48);
                        // 拖动时只预览，松开或键盘调整后才写库。
                        if changed || self.glass_preview.is_some() {
                            self.glass_preview = ui.input().down.then_some(amount);
                            if self.glass_preview.is_none() { p.glass_transparency = Some(amount); }
                            if changed { ui.request_repaint(); }
                        }
                    });
                }
            }
            ui.separator();
            ui.column().w_fill().gap(8).children(|ui| {
                ui.text("松林配色").font_semibold();
                ui.grid_cols(if compact { 2 } else { 3 }).w_fill().gap(6).children(|ui| {
                    for i in (0..CAT).filter(|i| !SCENES.contains(i)) {
                        let (name, tagline, light, dark) = PALETTES[i];
                        let ink = Color::hex(if t.is_dark() { dark } else { light });
                        let selected = p.theme == i;
                        let (pressed, card) = ui.row().w_fill().items_center().gap(8).px(10).py(6)
                            .rounded(9)
                            .bg(if selected {
                                ink.alpha(if t.is_dark() { 0.16 } else { 0.1 })
                            } else {
                                t.muted.alpha(if t.is_dark() { 0.4 } else { 0.45 })
                            })
                            .border(1, if selected { ink } else { Color::hex(0).alpha(0.) })
                            .hover(|s| s.bg(if selected {
                                ink.alpha(if t.is_dark() { 0.2 } else { 0.13 })
                            } else {
                                t.muted.alpha(if t.is_dark() { 0.7 } else { 0.85 })
                            }))
                            .children_with_response(|ui| {
                                ui.column().w(14).h(14).bg(ink).rounded_full().children(|_| {});
                                let hit = ui.button(name).ghost().small()
                                    .aria_description(if selected { "当前主题色" } else { "切换主题色" })
                                    .tooltip(format!("{name} · {tagline}"))
                                    .clicked();
                                ui.spacer();
                                if selected { ui.icon(Icon::Check).size(14).text_color(ink); }
                                hit
                            });
                        if card.hovered() { ui.set_cursor(cpui::CursorIcon::Pointer); }
                        if pressed || card.clicked() { p.theme = i; }
                    }
                });
            });
        });

        setting_section(ui, "字体", "输入名称搜索本机字体。字体重启后生效，正文字号、行距与会话列表密度即时生效。", |ui| {
            font_settings(ui, p, font_lists());
        });
        setting_section(ui, "对话", "助手回复跟随策略。智能上翻后暂停、回到底部恢复；始终新内容到达即贴底；手动只在点「回到底部」时滚动。", |ui| {
            ui.column().w_fill().gap(6).children(|ui| {
                ui.text("助手回复跟随").font_semibold();
                ui.segmented(&mut p.follow_mode).aria_label("助手回复跟随").children(|g| {
                    for (i, label) in ["智能", "始终", "手动"].into_iter().enumerate() {
                        g.item(i, label);
                    }
                });
            });
        });
        setting_section(ui, "显示与动效", "缩放比例、窗口材质与过渡效果。", |ui| {
            ui.row().w_fill().items_center().gap(12).flex_wrap().children(|ui| {
                ui.column().w_fill().gap(1).children(|ui| {
                    ui.text("界面缩放").font_semibold();
                    ui.text("缩放窗口内全部内容，窗口大小不变。").text_sm().muted();
                });
                ui.segmented(&mut p.zoom).aria_label("界面缩放").children(|g| {
                    for i in ZOOM_ORDER { g.item(i, format!("{}%", ZOOM_PERCENT[i])); }
                });
            });
            ui.separator();
            let mut show_pet = !p.hide_pet;
            setting_switch(ui, "窗口桌宠", "拖动摆放位置，单击打招呼，双击归位。空闲时它会打盹。", &mut show_pet);
            p.hide_pet = !show_pet;
            if show_pet { self.pet.controls(ui, db, &mut self.notice); }
            ui.separator();
            setting_switch(ui, "减少动态效果", "关闭流光、桌宠跳跃和界面过渡动画。", &mut p.reduce_motion);
        });

        setting_section(ui, "快捷键", "搜索或重绑应用级快捷键。字符组合键需含 ⌘/Ctrl/Alt；捕获时 Esc 取消，Backspace 或 Delete 恢复默认。", |ui| {
            let mut capture = self.shortcut_capture;
            if let Some(target) = capture {
                // 捕获期间每帧清掉焦点，避免按键同时写入搜索框等文本控件。
                ui.clear_focus();
                if ui.take_key(Key::Escape) {
                    capture = None;
                } else if ui.take_key(Key::Backspace) || ui.take_key(Key::Delete) {
                    p.shortcuts.remove(target);
                    capture = None;
                } else {
                    let pressed = ui.input().shortcuts.iter().copied()
                        .find(|shortcut| is_bindable_shortcut(*shortcut));
                    if let Some(shortcut) = pressed {
                        if let Some(text) = shortcut.to_text() {
                            p.shortcuts.insert(target.to_owned(), text);
                            capture = None;
                        }
                    }
                }
            }
            let search = ui.text_input(&mut self.shortcut_search)
                .w_fill().icon(Icon::Search)
                .aria_label("搜索快捷键")
                .placeholder("搜索快捷键名称或组合键")
                .response();
            if search.clicked() && capture.is_some() {
                capture = None;
            }
            let query = self.shortcut_search.trim().to_lowercase();
            let mut shown = 0usize;
            ui.column().w_fill().gap(8).children(|ui| {
                for binding in SHORTCUT_BINDINGS {
                    let current = p.shortcuts.get(binding.id)
                        .and_then(|text| parse_shortcut_text(text))
                        .unwrap_or_else(|| binding.default_shortcut());
                    let haystack = format!("{} {} {} {} {}", binding.id, binding.label, binding.hint, binding.default, current).to_lowercase();
                    let capturing = capture == Some(binding.id);
                    if !capturing && !query.is_empty() && !haystack.contains(&query) {
                        continue;
                    }
                    shown += 1;
                    ui.row().w_fill().items_center().gap(12).flex_wrap().children(|ui| {
                        ui.column().w_fill().gap(1).children(|ui| {
                            ui.text(binding.label).font_semibold();
                            ui.text(if capturing { "等待按键… Esc 取消，Backspace 或 Delete 恢复默认" } else { binding.hint })
                                .text_sm().muted().w_fill();
                        });
                        ui.row().px(10).py(3).rounded(6).bg(t.muted).border(1, t.border).children(|ui| {
                            ui.text(current.to_string()).text_sm().font_semibold();
                        });
                        if ui.button(if capturing { "取消重绑" } else { "重绑" }).small().outline()
                            .aria_label(format!("重绑{}", binding.label))
                            .tooltip(if capturing { "Esc 取消，Backspace 或 Delete 恢复默认" } else { "按下新的组合键" })
                            .clicked()
                        {
                            capture = if capturing { None } else { Some(binding.id) };
                            if capture.is_some() { ui.clear_focus(); }
                        }
                    });
                }
            });
            if shown == 0 {
                ui.text("没有匹配的快捷键").text_sm().muted();
            }
            self.shortcut_capture = capture;
        });

        if before != (p.mode, p.theme, p.zoom, p.glass, p.glass_transparency, p.reduce_motion, p.hide_pet, p.shortcuts.clone(), (p.font_size, p.line_spacing, p.sidebar_density, p.follow_mode, p.font.clone(), p.mono_font.clone(), p.wallpaper_strength, p.wallpaper_blur)) {
            match store::put(db, "desktop", p) {
                Ok(()) => { self.notice.clear(); self.apply(ui); }
                Err(e) => {
                    (p.mode, p.theme, p.zoom, p.glass, p.glass_transparency, p.reduce_motion, p.hide_pet, p.shortcuts, (p.font_size, p.line_spacing, p.sidebar_density, p.follow_mode, p.font, p.mono_font, p.wallpaper_strength, p.wallpaper_blur)) = before;
                    self.notice = e;
                }
            }
        }
    }
}

#[test]
fn pet_image_retains_transparency_and_position_across_reload_and_reset() {
    use cpui::{Context, Offscreen};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.prefs.pet_position = Some((1., 1.));
    assert!(app.save(&db));
    let mut pixels = [2, 240, 80, 255].repeat(392 * 196);
    pixels[..392 * 16 * 4].fill(0);
    let png = cpui_render::png::encode(392, 196, &pixels);
    let image = crate::images::Source::Paste(png).load(PetImage::SIDE).unwrap();
    assert_eq!(image.size(), (196, 98));
    app.pet.set(&db, Some(image)).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!(app.pet.image.as_ref().unwrap().rgba()[3], 0);
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut screen = Offscreen::new(842., 550., 1.).unwrap();
    ctx.frame(&mut screen, &mut window);
    let snap = screen.snapshot();
    let green = |x: usize, y: usize| {
        let [_, r, g, _] = snap.pixels[y * 842 + x].to_be_bytes();
        g > 220 && r < 50
    };
    assert!(green(801, 497) && !green(801, 460));
    window.db.execute_batch("PRAGMA query_only=ON").unwrap();
    assert!(window.app.pet.set(&window.db, None).is_err());
    assert!(window.app.pet.image.is_some());
    window.db.execute_batch("PRAGMA query_only=OFF").unwrap();
    window.app.pet.set(&window.db, None).unwrap();
    let app = Desktop::load(&window.db, ":memory:".into()).unwrap();
    assert!(app.pet.image.is_none());
    assert_eq!(app.prefs.pet_position, Some((1., 1.)));
}

#[cfg(test)]
#[test]
fn frosted_surface_contrast_and_monotonic_transparency() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    let (light, dark) = app.themes();
    for (name, base, expected_floor) in [("浅色", light, 0.64_f32), ("深色", dark, 0.56_f32)] {
        let mut solid = base;
        solid.background.a = 1.0;
        let mut mid = base;
        mid.background.a = 0.45;
        let mut high = base;
        high.background.a = 0.0;

        let s_solid = frosted_surface(solid);
        let s_mid = frosted_surface(mid);
        let s_high = frosted_surface(high);
        assert!(s_solid.a > s_mid.a && s_mid.a > s_high.a, "{name}透明度应随滑杆单调递减");
        assert!((s_high.a - expected_floor).abs() < 0.01, "{name}高透下限应为 {expected_floor}，实际 {}", s_high.a);
        if name == "深色" {
            // 深色高透表面不能染蓝，保持中性黑灰。
            assert!(s_high.b - s_high.r <= 0.03, "深色高透面板应保持中性，实际 {:?}", s_high);
        }
        // 高透边框对比度仍保留可见性，且投影 alpha 必须归零避免 cpui 四角小方块伪影。
        let b_high = frosted_border(high);
        let border_floor = if name == "深色" { 0.48 } else { 0.80 };
        assert!(b_high.a >= border_floor, "{name}高透边框不透明度偏低: {}", b_high.a);
        assert_eq!(frosted_shadow(mid).a, 0.0, "{name}磨砂态投影 alpha 应归零避免四角方块");
        assert_eq!(frosted_shadow(high).a, 0.0, "{name}高透态投影 alpha 应归零避免四角方块");
    }
}

/// Graphite 深色、半透明磨砂侧栏与分层细边回归：深色基底对齐中性石墨，侧栏透出壁纸且文字保持对比。
#[cfg(test)]
#[test]
fn graphite_dark_palette_uses_translucent_sidebar_and_thin_card_edge() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!((app.prefs.wallpaper_strength(), app.prefs.wallpaper_blur()), (100, 4));
    let (light, dark) = app.themes();
    let rgb = |c: Color| {
        (
            (c.r * 255.).round() as u8,
            (c.g * 255.).round() as u8,
            (c.b * 255.).round() as u8,
        )
    };
    assert_eq!(rgb(dark.background), (0x12, 0x13, 0x15));
    assert_eq!(rgb(dark.surface), (0x1f, 0x22, 0x25));
    assert_eq!(rgb(dark.muted), (0x18, 0x1b, 0x1e));
    assert_eq!(rgb(dark.secondary), (0x24, 0x27, 0x2b));
    assert_eq!(rgb(dark.border), (0x2a, 0x2d, 0x31));
    assert_eq!(rgb(dark.border_strong), (0x58, 0x5d, 0x64));
    let rail = sidebar_bg(dark);
    assert_eq!(rgb(rail), (0x0c, 0x0d, 0x0f));
    assert!((0.45..0.70).contains(&rail.a), "深色侧栏应为半透明磨砂，实际 alpha={}", rail.a);
    let light_rail = sidebar_bg(light);
    assert!((0.45..0.75).contains(&light_rail.a), "浅色侧栏应为半透明磨砂，实际 alpha={}", light_rail.a);
    // 侧栏叠在自选壁纸遮罩层上，极亮/极暗壁纸下正文对比仍需可读，且能透出壁纸明暗。
    let blend = |under: (u8, u8, u8), over: Color| -> (u8, u8, u8) {
        let ch = |c: f32, u: u8| ((c * over.a + (f32::from(u) / 255.) * (1. - over.a)) * 255.).round() as u8;
        (ch(over.r, under.0), ch(over.g, under.1), ch(over.b, under.2))
    };
    let luminance = |c: (u8, u8, u8)| {
        let lin = |v: u8| {
            let s = f32::from(v) / 255.;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.0) + 0.7152 * lin(c.1) + 0.0722 * lin(c.2)
    };
    let contrast = |a: (u8, u8, u8), b: (u8, u8, u8)| {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    };
    let dark_bright = blend(blend((255, 255, 255), backdrop::custom_scrim(dark, false)), rail);
    let dark_dark = blend(blend((0, 0, 0), backdrop::custom_scrim(dark, false)), rail);
    assert!(contrast(dark_bright, rgb(dark.foreground)) >= 4.5, "深色侧栏在亮壁纸下正文对比不足: {dark_bright:?}");
    assert!(luminance(dark_bright) > luminance(dark_dark) + 0.005, "深色半透明侧栏应透出壁纸明暗变化");
    let light_dark = blend(blend((0, 0, 0), backdrop::custom_scrim(light, false)), light_rail);
    let light_bright = blend(blend((255, 255, 255), backdrop::custom_scrim(light, false)), light_rail);
    assert!(contrast(light_dark, rgb(light.foreground)) >= 4.5, "浅色侧栏在暗壁纸下正文对比不足: {light_dark:?}");
    assert!(luminance(light_bright) > luminance(light_dark) + 0.005, "浅色半透明侧栏应透出壁纸明暗变化");
    assert!((sidebar_divider(dark).a - 0.42).abs() < 0.001);
    let mut glass = dark;
    glass.background.a = 0.45;
    let edge = frosted_border(glass);
    assert_eq!(rgb(edge), (0x58, 0x5d, 0x64));
    assert!((0.48..=0.62).contains(&edge.a), "石墨细边应保持半透明细线: {}", edge.a);
    let solid_edge = frosted_border(dark);
    assert_eq!(rgb(solid_edge), (0x58, 0x5d, 0x64));
    assert!((solid_edge.a - 0.48).abs() < 0.001, "实色深色卡片同样使用石墨半透明细边");
    let mut light_glass = light;
    light_glass.background.a = 0.45;
    assert!(frosted_surface(light_glass).a >= 0.64, "浅色高透卡片仍需可读底");
    assert!(frosted_border(light_glass).a >= 0.86, "浅色高透卡片仍需清晰边框");
}

/// 偏好设置松林配色：点击卡片应即时生效、落库，切换后窗口背景像素随选色变化。
#[cfg(test)]
#[test]
fn settings_pine_palette_click_applies_and_persists() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "settings");
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut screen = Offscreen::new(1220., 1600., 1.).unwrap();
    for _ in 0..2 { ctx.frame(&mut screen, &mut window); }
    let click = |ctx: &mut Context, window: &mut Window, screen: &mut Offscreen, label: &str| {
        let tree = ctx.accessibility();
        let id = tree.nodes.iter().find(|(_, n)| n.role() == cpui::accesskit::Role::Button && n.label() == Some(label))
            .unwrap_or_else(|| panic!("未找到按钮 {label}")).0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        for _ in 0..2 { ctx.frame(screen, window); }
    };
    let rgb = |c: Color| (
        (c.r * 255.).round() as u8,
        (c.g * 255.).round() as u8,
        (c.b * 255.).round() as u8,
    );

    click(&mut ctx, &mut window, &mut screen, "樱花");
    assert_eq!(window.app.prefs.theme, 2);
    let persisted = store::get::<Preferences>(&window.db, "desktop").unwrap();
    assert_eq!(persisted.theme, 2, "松林配色点击后应写入 desktop 偏好");
    let (light, dark) = window.app.themes();
    assert_eq!(rgb(light.accent), (0xc2, 0x1e, 0x5b));
    assert_eq!(rgb(dark.accent), (0xff, 0x8a, 0xb6));
    let pink_px = screen.snapshot().pixels[300 * 1220 + 4];
    let [_, pr, pg, pb] = pink_px.to_be_bytes();

    click(&mut ctx, &mut window, &mut screen, "薄荷");
    assert_eq!(window.app.prefs.theme, 8);
    let persisted = store::get::<Preferences>(&window.db, "desktop").unwrap();
    assert_eq!(persisted.theme, 8, "再次切换松林配色应更新持久化");
    let teal_px = screen.snapshot().pixels[300 * 1220 + 4];
    let [_, tr, tg, tb] = teal_px.to_be_bytes();
    assert_ne!((pr, pg, pb), (tr, tg, tb), "切换松林配色后实际窗口背景应变化");
    assert!(pr > pg, "樱花浅色背景下窗口侧栏应偏暖粉，实际 RGB=({pr},{pg},{pb})");
    assert!(tg > tr, "薄荷浅色背景下窗口侧栏应偏青绿，实际 RGB=({tr},{tg},{tb})");

    let expected_light = Color::hex(0x007368);
    assert_eq!(rgb(window.app.themes().0.accent), rgb(expected_light));
    let reloaded = Desktop::load(&window.db, ":memory:".into()).unwrap();
    assert_eq!(reloaded.prefs.theme, 8, "重新加载后应保持所选松林配色");
}

/// 未选自定义壁纸时也要能调节内置壁纸的强度与模糊。
#[cfg(test)]
#[test]
fn wallpaper_controls_are_available_without_custom_image() {
    use cpui::{Context, Offscreen, accesskit::Role};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "settings");
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut screen = Offscreen::new(1220., 810., 1.).unwrap();
    for _ in 0..2 { ctx.frame(&mut screen, &mut window); }
    let has_slider = |label: &str| ctx.accessibility().nodes.iter().any(|(_, n)| n.role() == Role::Slider && n.label() == Some(label));
    assert!(has_slider("壁纸强度"), "内置壁纸也应显示强度调节");
    assert!(has_slider("壁纸模糊"), "内置壁纸也应显示模糊调节");
    assert!(ctx.accessibility().nodes.iter().any(|(_, n)| n.label() == Some("选择本地壁纸")));
    assert!(!ctx.accessibility().nodes.iter().any(|(_, n)| n.label() == Some("恢复内置壁纸")));
}

/// 离屏像素实测：验证磨砂卡片四角内部不再出现 cpui shadow Covered 导致的暗色小方块，
/// 并按需输出离屏验证对比图到 `DOGGY_FROST_VERIFY_DIR` 供视觉复核。
#[cfg(test)]
#[test]
fn frosted_card_corners_have_no_shadow_squares_and_render_clean() {
    use cpui::{Context, Offscreen};

    struct CardProbe {
        strength: u8,
        with_buggy_shadow: bool,
    }
    impl cpui::App for CardProbe {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            let mut t = ui.theme();
            t.background.a = 1. - f32::from(self.strength) / 100.;
            // 用略亮中性底模拟透过原生材质的背景光，放大半透明卡片下的阴影四角对比。
            let backdrop_base = if t.is_dark() { Color::hex(0x404040) } else { Color::hex(0xdce4ec) };
            ui.with_theme(t, |ui| {
                // 保留均匀背景光：磨砂态已叠加虚化插画，这里只测投影四角伪影，不受背景内容扰动。
                ui.column().fill().overflow_hidden().bg(backdrop_base).children(|ui| {
                    ui.column().fill().p(24).gap(16).children(|ui| {
                        let shadow = if self.with_buggy_shadow {
                            t.shadow.alpha(0.28)
                        } else {
                            frosted_shadow(t)
                        };
                        ui.column()
                            .w_fill()
                            .h(140)
                            .bg(frosted_surface(t))
                            .border(1, frosted_border(t))
                            .rounded(12)
                            .shadow(14, 3, shadow)
                            .p(16)
                            .gap(6)
                            .children(|ui| {
                                ui.text("磨砂卡片正文对比测试").font_semibold();
                                ui.text("四角内部像素应与中心底色平滑一致，不得出现 r×r 暗色小方块。").text_sm().muted();
                            });
                    });
                });
            });
        }
    }

    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    let (light, dark) = app.themes();

    // 用原设置面板的投影强度做对照，取圆角内外同一水平线上的两个像素。
    let measure_corner_drop = |is_dark: bool, with_buggy_shadow: bool| -> (i32, Vec<u32>, u32, u32) {
        let mut target = Offscreen::new(420., 220., 1.).unwrap();
        let mut ctx = Context::new(if is_dark { dark } else { light });
        let mut probe = CardProbe { strength: 75, with_buggy_shadow };
        ctx.frame(&mut target, &mut probe);
        ctx.frame(&mut target, &mut probe);
        let snap = target.snapshot();
        let luma = |x: usize, y: usize| -> i32 {
            let [_, r, g, b] = snap.pixels[y * snap.width as usize + x].to_be_bytes();
            (i32::from(r) + i32::from(g) + i32::from(b)) / 3
        };
        // 卡片左上角 rect=(24, 24), radius=12:
        // (31, 31) 落在圆角内切矩形 r×r 角盒内且在圆弧内侧；(42, 31) 在角盒外同一水平线。
        let in_corner_box = luma(31, 31);
        let beside_corner_box = luma(42, 31);
        ((beside_corner_box - in_corner_box).abs(), snap.pixels.to_vec(), snap.width, snap.height)
    };

    let (buggy_drop, buggy_px, w, h) = measure_corner_drop(true, true);
    let (fixed_dark_drop, fixed_dark_px, _, _) = measure_corner_drop(true, false);
    let (fixed_light_drop, fixed_light_px, _, _) = measure_corner_drop(false, false);

    assert!(buggy_drop >= 4, "对照组（开投影）应复现四角暗块跳变，实际亮度差={buggy_drop}");
    assert!(fixed_dark_drop <= 1, "修复后深色磨砂卡片四角内部不得有暗块，实际亮度差={fixed_dark_drop}");
    assert!(fixed_light_drop <= 1, "修复后浅色磨砂卡片四角内部不得有暗块，实际亮度差={fixed_light_drop}");

    if let Ok(dir) = std::env::var("DOGGY_FROST_VERIFY_DIR") {
        let path = std::path::Path::new(&dir);
        let _ = std::fs::create_dir_all(path);
        let save_ppm = |name: &str, px: &[u32]| {
            let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
            for &p in px {
                let [_, r, g, b] = p.to_be_bytes();
                out.extend_from_slice(&[r, g, b]);
            }
            std::fs::write(path.join(name), out).unwrap();
        };
        save_ppm("corner_before_shadow.ppm", &buggy_px);
        save_ppm("corner_after_dark.ppm", &fixed_dark_px);
        save_ppm("corner_after_light.ppm", &fixed_light_px);
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn glass_drag_only_saves_on_release_and_rolls_back_on_failure() {
    use cpui::{Context, Offscreen, accesskit::Role};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    // 旧偏好没有透明度字段，升级后应保留原来的主题和毛玻璃开关。
    store::put(&db, "desktop", &serde_json::json!({"theme":10,"glass":true})).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!((app.prefs.theme, app.prefs.transparency()), (DOG, 55));
    app.navigate(&db, "settings");
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut screen = Offscreen::new(1220., 810., 1.).unwrap();
    for _ in 0..2 { ctx.frame(&mut screen, &mut window); }
    let bounds = ctx.accessibility().nodes.iter().find(|(_, n)| n.role() == Role::Slider && n.label() == Some("磨砂透明度"))
        .unwrap().1.bounds().unwrap();
    let saved = |db: &Connection| store::get::<Preferences>(db, "desktop").unwrap().transparency();
    for (x, wanted) in [(bounds.x1 - 1., 100), (bounds.x0 + 1., 0)] {
        let last = saved(&window.db);
        if wanted == 0 { window.db.execute_batch("PRAGMA query_only=ON").unwrap(); }
        ctx.input.pointer = Some((x as f32, ((bounds.y0 + bounds.y1) / 2.) as f32));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut screen, &mut window);
        assert_eq!(window.app.glass_preview, Some(wanted));
        assert_eq!(saved(&window.db), last);
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut screen, &mut window);
        assert!(window.app.glass_preview.is_none());
        assert_eq!(saved(&window.db), 100);
        assert_eq!(window.app.prefs.transparency(), 100);
        assert_eq!(window.app.notice.is_empty(), wanted == 100);
    }
}

#[test]
fn zoom_scales_content_without_resizing_the_window() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut screen = Offscreen::new(1010., 660., 1.).unwrap();
    assert_eq!(ctx.frame(&mut screen, &mut window).window_size, None);
    let mut click = |ctx: &mut Context, window: &mut Window, label: &str| {
        let tree = ctx.accessibility();
        let id = tree.nodes.iter().find(|(_, n)| n.label() == Some(label))
            .unwrap_or_else(|| panic!("未找到 {label}")).0;
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        for _ in 0..2 {
            assert_eq!(ctx.frame(&mut screen, window).window_size, None);
        }
    };
    for (label, scale) in [("120%", 1.2), ("90%", 0.9), ("110%", 1.1), ("100%", 1.)] {
        click(&mut ctx, &mut window, "整体缩放");
        click(&mut ctx, &mut window, label);
        assert_eq!(ctx.zoom(), scale);
        assert_eq!(Desktop::load(&window.db, ":memory:".into()).unwrap().zoom(), scale);
        if label == "120%" { click(&mut ctx, &mut window, "AI 对话"); }
    }
    window.db.execute_batch("PRAGMA query_only=ON").unwrap();
    click(&mut ctx, &mut window, "整体缩放");
    click(&mut ctx, &mut window, "120%");
    assert!(!window.app.notice.is_empty());
    assert_eq!(ctx.zoom(), 1.);
    assert_eq!(window.app.zoom(), 1.);
}

pub(crate) fn setting_section(ui: &mut Ui<'_>, title: &str, description: &str, body: impl FnOnce(&mut Ui<'_>)) {
    let t = ui.theme();
    ui.column().w_fill().gap(6).children(|ui| {
        ui.column().w_fill().px(2).gap(1).children(|ui| {
            ui.text(title).text_size(14).font_semibold();
            if !description.is_empty() {
                ui.text(description).text_sm().muted().w_fill();
            }
        });
        ui.column()
            .w_fill()
            .bg(frosted_surface(t))
            .border(1, frosted_border(t))
            .rounded(12)
            .shadow(14, 3, frosted_shadow(t))
            .p(16)
            .gap(12)
            .children(body);
    });
}

pub(super) fn setting_switch(ui: &mut Ui<'_>, title: &str, hint: &str, value: &mut bool) {
    ui.row().w_fill().gap(12).items_center().children(|ui| {
        ui.column().w_fill().gap(1).children(|ui| {
            ui.text(title).font_semibold();
            if !hint.is_empty() {
                ui.text(hint).text_sm().muted().w_fill();
            }
        });
        ui.switch(value, "").aria_label(title).aria_description(hint);
    });
}

#[test]
fn preferences_font_size_and_line_spacing_normalize_old_values() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    // 旧配置缺字段时用默认值：字号 14、行距 1.25。
    store::put(&db, "desktop", &serde_json::json!({"theme": 0})).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!((app.prefs.font_size, app.prefs.line_spacing), (14, 1.25));
    // 旧的 13..=16 分段值继续可用；越界值夹紧到 12..=28 与 1.2..=2.2。
    store::put(&db, "desktop", &serde_json::json!({"font_size": 16, "line_spacing": 1.6})).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!((app.prefs.font_size, app.prefs.line_spacing), (16, 1.6));
    for (font, spacing, expected) in [(99, 9.0, (28, 2.2)), (4, 0.1, (12, 1.2))] {
        store::put(&db, "desktop", &serde_json::json!({"font_size": font, "line_spacing": spacing})).unwrap();
        let app = Desktop::load(&db, ":memory:".into()).unwrap();
        assert_eq!((app.prefs.font_size, app.prefs.line_spacing), expected, "旧值应夹紧：{font}/{spacing}");
    }
}

#[test]
fn sidebar_density_defaults_to_standard_and_normalizes_old_values() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    // 旧偏好没有密度字段时保持标准档。
    store::put(&db, "desktop", &serde_json::json!({"theme": 0})).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!(app.prefs.sidebar_density, 1);
    let _ = app.themes();
    assert_eq!((crate::desktop::sidebar_density().row_height, crate::desktop::sidebar_density().font_size), (32., 13.5));
    // 三档合法下标原样保留；越界值夹回最后一档。
    for (saved, expected) in [(0, 0), (1, 1), (2, 2), (9, 2)] {
        store::put(&db, "desktop", &serde_json::json!({"sidebar_density": saved})).unwrap();
        let app = Desktop::load(&db, ":memory:".into()).unwrap();
        assert_eq!(app.prefs.sidebar_density, expected, "旧密度值 {saved} 应归一为 {expected}");
    }
}

#[test]
fn sidebar_density_segmented_switches_persists_and_reapplies() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, Role, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "settings");
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(1220., 2000., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let click = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, label: &str| {
        let (id, _) = ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == Role::RadioButton && n.label() == Some(label))
            .unwrap_or_else(|| panic!("缺少密度选项 {label}"));
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        frame(ctx, target, window);
    };
    let persisted = |db: &Connection| store::get::<Preferences>(db, "desktop").unwrap();
    frame(&mut ctx, &mut target, &mut window);
    for (label, index, expected) in [
        ("紧凑", 0, (28., 13.)),
        ("舒适", 2, (36., 14.)),
        ("标准", 1, (32., 13.5)),
    ] {
        click(&mut ctx, &mut target, &mut window, label);
        assert_eq!(window.app.prefs.sidebar_density, index);
        assert_eq!(persisted(&window.db).sidebar_density, index);
        let density = crate::desktop::sidebar_density();
        assert_eq!((density.row_height, density.font_size), expected, "{label}档应下发对应行高与字号");
    }
}

#[test]
fn follow_mode_defaults_to_smart_and_normalizes_old_values() {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    // 旧偏好没有跟随字段时默认智能跟随。
    store::put(&db, "desktop", &serde_json::json!({"theme": 0})).unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!(app.prefs.follow_mode, 0);
    let _ = app.themes();
    assert_eq!(crate::desktop::follow_mode(), crate::desktop::FollowMode::Smart);
    // 三档合法下标原样保留；越界非法值回退智能，不落到手动。
    for (saved, expected, mode) in [
        (0, 0, crate::desktop::FollowMode::Smart),
        (1, 1, crate::desktop::FollowMode::Always),
        (2, 2, crate::desktop::FollowMode::Manual),
        (9, 0, crate::desktop::FollowMode::Smart),
    ] {
        store::put(&db, "desktop", &serde_json::json!({"follow_mode": saved})).unwrap();
        let app = Desktop::load(&db, ":memory:".into()).unwrap();
        assert_eq!(app.prefs.follow_mode, expected, "旧跟随值 {saved} 应归一为 {expected}");
        let _ = app.themes();
        assert_eq!(crate::desktop::follow_mode(), mode, "跟随值 {saved} 应下发 {mode:?}");
    }
}

#[test]
fn follow_mode_segmented_switches_persists_and_applies() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, Role, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "settings");
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(1220., 2000., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let click = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, label: &str| {
        let (id, _) = ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == Role::RadioButton && n.label() == Some(label))
            .unwrap_or_else(|| panic!("缺少跟随选项 {label}"));
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        }));
        frame(ctx, target, window);
    };
    let persisted = |db: &Connection| store::get::<Preferences>(db, "desktop").unwrap();
    frame(&mut ctx, &mut target, &mut window);
    for (label, index, mode) in [
        ("始终", 1, crate::desktop::FollowMode::Always),
        ("手动", 2, crate::desktop::FollowMode::Manual),
        ("智能", 0, crate::desktop::FollowMode::Smart),
    ] {
        click(&mut ctx, &mut target, &mut window, label);
        assert_eq!(window.app.prefs.follow_mode, index, "{label}档下标");
        assert_eq!(persisted(&window.db).follow_mode, index, "{label}档应落库");
        assert_eq!(crate::desktop::follow_mode(), mode, "{label}档应即时下发消息区");
    }
}

#[test]
fn font_size_and_line_spacing_steppers_step_persist_and_disable_at_bounds() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, Role, TreeId}};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "settings");
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(1220., 2000., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let find = |ctx: &Context, label: &str| {
        ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label))
            .unwrap_or_else(|| panic!("缺少按钮 {label}"))
    };
    let click = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, label: &str| -> bool {
        let (id, _) = find(ctx, label);
        let applied = ctx.accessibility_action(ActionRequest {
            action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
        });
        frame(ctx, target, window);
        applied
    };
    let persisted = |db: &Connection| store::get::<Preferences>(db, "desktop").unwrap();
    let all_text = |ctx: &Context| ctx.accessibility().nodes.iter()
        .filter_map(|(_, n)| n.value().or_else(|| n.label()).map(str::to_string))
        .collect::<Vec<_>>().join("\n");
    frame(&mut ctx, &mut target, &mut window);
    let rendered = all_text(&ctx);
    assert!(rendered.contains("14 pt") && rendered.contains("1.25"), "初始应显示默认字号与行距：\n{rendered}");

    assert!(click(&mut ctx, &mut target, &mut window, "增大正文字号"), "字号步进按钮应可点击");
    assert_eq!(window.app.prefs.font_size, 15);
    assert_eq!(persisted(&window.db).font_size, 15);
    assert!(click(&mut ctx, &mut target, &mut window, "减小正文字号"));
    assert_eq!(window.app.prefs.font_size, 14);

    assert!(click(&mut ctx, &mut target, &mut window, "增大行距"));
    assert_eq!(window.app.prefs.line_spacing, 1.35);
    assert_eq!(persisted(&window.db).line_spacing, 1.35);
    assert!(click(&mut ctx, &mut target, &mut window, "减小行距"));
    assert_eq!(window.app.prefs.line_spacing, 1.25);
    assert!(click(&mut ctx, &mut target, &mut window, "减小行距"));
    assert_eq!(window.app.prefs.line_spacing, 1.2, "低于下限时夹紧到 1.2");
    assert!(find(&ctx, "减小行距").1.is_disabled(), "到下限后减小行距应置灰");
    assert!(!click(&mut ctx, &mut target, &mut window, "减小行距"), "置灰边界不接受点击");
    assert_eq!(window.app.prefs.line_spacing, 1.2, "置灰边界点击不再变化");

    // 推高到上限，确认字号与行距都在边界置灰且不再越界。
    window.app.prefs.font_size = 27;
    window.app.prefs.line_spacing = 2.15;
    window.app.save(&window.db);
    frame(&mut ctx, &mut target, &mut window);
    assert!(click(&mut ctx, &mut target, &mut window, "增大正文字号"));
    assert_eq!(window.app.prefs.font_size, 28);
    assert!(find(&ctx, "增大正文字号").1.is_disabled(), "到上限后增大字号应置灰");
    assert!(click(&mut ctx, &mut target, &mut window, "增大行距"));
    assert_eq!(window.app.prefs.line_spacing, 2.2);
    assert!(find(&ctx, "增大行距").1.is_disabled(), "到上限后增大行距应置灰");
    assert!(!click(&mut ctx, &mut target, &mut window, "增大行距"));
    assert_eq!(window.app.prefs.line_spacing, 2.2);
}

#[test]
fn font_size_stepper_click_lands_when_font_lists_become_ready_mid_frame() {
    use cpui::{Context, Offscreen, accesskit::{Action, ActionRequest, Role, TreeId}};
    struct FontSettingsProbe {
        prefs: Preferences,
        lists: Option<[FontChoices; 2]>,
    }
    impl cpui::App for FontSettingsProbe {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            setting_section(ui, "字体", "", |ui| font_settings(ui, &mut self.prefs, self.lists.as_ref()));
        }
    }
    let mut probe = FontSettingsProbe { prefs: Preferences::default(), lists: None };
    let mut ctx = Context::new(Theme::light());
    let mut target = Offscreen::new(1220., 2000., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, probe: &mut FontSettingsProbe| {
        ctx.frame(target, probe);
        ctx.frame(target, probe);
    };
    let find = |ctx: &Context, label: &str| {
        let (id, node) = ctx.accessibility().nodes.into_iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label))
            .unwrap_or_else(|| panic!("缺少按钮 {label}"));
        (id, node.is_disabled())
    };

    frame(&mut ctx, &mut target, &mut probe);
    let (loading_up, loading_up_disabled) = find(&ctx, "增大正文字号");
    let (loading_down, _) = find(&ctx, "减小正文字号");
    assert!(!loading_up_disabled, "字体列表加载中字号步进按钮也应可用");
    assert_eq!(probe.prefs.font_size, Preferences::DEFAULT_FONT_SIZE);

    // 模拟字体扫描在两次无障碍操作之间完成：点击仍指向加载态那一帧取到的节点 id。
    probe.lists = Some([
        vec![("", "系统默认"), ("测试界面字体", "测试界面字体")],
        vec![("", "系统默认"), ("测试等宽字体", "测试等宽字体")],
    ]);
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click, target_tree: TreeId::ROOT, target_node: loading_up, data: None,
    }));
    frame(&mut ctx, &mut target, &mut probe);
    assert_eq!(probe.prefs.font_size, 15, "字体列表就绪的同一帧内，加载态节点上的点击不应丢失");

    let (ready_up, _) = find(&ctx, "增大正文字号");
    let (ready_down, _) = find(&ctx, "减小正文字号");
    assert_eq!(ready_up, loading_up, "字体列表就绪不应改变增大字号按钮的节点 id");
    assert_eq!(ready_down, loading_down, "字体列表就绪不应改变减小字号按钮的节点 id");

    // 就绪后继续用当前快照操作同一组按钮。
    assert!(ctx.accessibility_action(ActionRequest {
        action: Action::Click, target_tree: TreeId::ROOT, target_node: ready_down, data: None,
    }));
    frame(&mut ctx, &mut target, &mut probe);
    assert_eq!(probe.prefs.font_size, Preferences::DEFAULT_FONT_SIZE);
}

#[test]
fn shortcuts_default_fallback_and_override_apply() {
    use cpui::Shortcut;
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    // 未保存任何快捷键时使用各平台默认组合。
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    let _ = app.themes();
    assert_eq!(
        crate::desktop::configured_shortcut("global.search"),
        Shortcut::command('k')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("chat.find"),
        Shortcut::command('f')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("chat.find_replace"),
        Shortcut::command('f').alt()
    );
    assert_eq!(
        crate::desktop::configured_shortcut("git.next_hunk"),
        Shortcut::new('n')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("git.previous_hunk"),
        Shortcut::new('p')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("tasks.search"),
        Shortcut::command('/')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("tasks.page1"),
        Shortcut::command('1')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("tasks.page4"),
        Shortcut::command('4')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("tasks.today"),
        Shortcut::command('b')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("tasks.new"),
        Shortcut::command('n')
    );

    // 合法覆盖生效并持久化；无修饰键、CPUI 内建编辑组合、普通编辑键与未知 ID 在规范化时剔除。
    store::put(
        &db,
        "desktop",
        &serde_json::json!({
            "shortcuts": {
                "global.search": "mod-shift-k",
                "chat.find": "a",
                "chat.find_replace": "mod-z",
                "tasks.new": "mod-enter",
                "unknown": "mod-u"
            }
        }),
    )
    .unwrap();
    let app = Desktop::load(&db, ":memory:".into()).unwrap();
    assert_eq!(app.prefs.shortcuts.len(), 1, "非法与未知快捷键应被剔除");
    let _ = app.themes();
    assert_eq!(
        crate::desktop::configured_shortcut("global.search"),
        Shortcut::command('k').shift()
    );
    assert_eq!(
        crate::desktop::configured_shortcut("chat.find"),
        Shortcut::command('f')
    );
    assert_eq!(
        crate::desktop::configured_shortcut("chat.find_replace"),
        Shortcut::command('f').alt()
    );
    assert_eq!(
        crate::desktop::configured_shortcut("tasks.new"),
        Shortcut::command('n')
    );
    let reloaded = store::get::<Preferences>(&db, "desktop").unwrap();
    assert_eq!(
        reloaded.shortcuts.get("global.search").map(String::as_str),
        Some("mod-shift-k")
    );
}

#[test]
fn shortcut_rebinding_captures_persists_and_can_cancel_or_reset() {
    use cpui::{
        Context, Key, Offscreen, Shortcut,
        accesskit::{Action, ActionRequest, Role, TreeId},
    };
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.navigate(&db, "settings");
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(1220., 1600., 1.).unwrap();
    let frame = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window| {
        ctx.frame(target, window);
        ctx.frame(target, window);
    };
    let click = |ctx: &mut Context, target: &mut Offscreen, window: &mut Window, label: &str| {
        let (id, _) = ctx
            .accessibility()
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
            .unwrap_or_else(|| panic!("缺少快捷键按钮 {label}"));
        assert!(ctx.accessibility_action(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        }));
        frame(ctx, target, window);
    };

    frame(&mut ctx, &mut target, &mut window);
    click(&mut ctx, &mut target, &mut window, "重绑全局搜索");
    assert_eq!(window.app.shortcut_capture, Some("global.search"));
    ctx.input.push_shortcut(Shortcut::command('j'));
    frame(&mut ctx, &mut target, &mut window);
    assert_eq!(
        window
            .app
            .prefs
            .shortcuts
            .get("global.search")
            .map(String::as_str),
        Some("mod-j")
    );
    assert_eq!(
        store::get::<Preferences>(&window.db, "desktop")
            .unwrap()
            .shortcuts
            .get("global.search")
            .map(String::as_str),
        Some("mod-j")
    );
    assert_eq!(
        crate::desktop::configured_shortcut("global.search"),
        Shortcut::command('j')
    );
    assert!(
        window.app.query.is_empty(),
        "捕获的全局搜索快捷键不能同时打开搜索框"
    );

    click(&mut ctx, &mut target, &mut window, "重绑全局搜索");
    ctx.input.push_key(Key::Escape);
    frame(&mut ctx, &mut target, &mut window);
    assert_eq!(
        window
            .app
            .prefs
            .shortcuts
            .get("global.search")
            .map(String::as_str),
        Some("mod-j"),
        "Esc 取消不改绑定"
    );

    click(&mut ctx, &mut target, &mut window, "重绑全局搜索");
    ctx.input.push_key(Key::Backspace);
    frame(&mut ctx, &mut target, &mut window);
    assert!(
        !window.app.prefs.shortcuts.contains_key("global.search"),
        "Backspace 恢复默认时移除覆盖"
    );
    assert_eq!(
        crate::desktop::configured_shortcut("global.search"),
        Shortcut::command('k')
    );
}

#[test]
#[ignore = "生成设置页密度分段截图到 target/verification/b5-density/"]
fn sidebar_density_settings_snapshot() {
    use cpui::{Context, Offscreen};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/b5-density");
    std::fs::create_dir_all(&dir).unwrap();
    for (dark, name) in [(false, "light"), (true, "dark")] {
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.prefs.reduce_motion = true;
        app.prefs.hide_pet = true;
        app.navigate(&db, "settings");
        let (light, night) = app.themes();
        let mut ctx = Context::new(if dark { night } else { light });
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(1220., 1900., 1.).unwrap();
        for _ in 0..3 {
            ctx.frame(&mut target, &mut window);
        }
        let snap = target.snapshot();
        let rgba: Vec<u8> = snap.pixels.iter().flat_map(|p| {
            let [a, r, g, b] = p.to_be_bytes();
            [r, g, b, a]
        }).collect();
        std::fs::write(
            dir.join(format!("settings-density-{name}.png")),
            cpui_render::png::encode(snap.width, snap.height, &rgba),
        ).unwrap();
    }
}

#[test]
fn max_font_size_and_line_spacing_do_not_overflow_narrow_settings() {
    use cpui::{Context, Offscreen};
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    app.prefs.font_size = Preferences::MAX_FONT_SIZE;
    app.prefs.line_spacing = Preferences::MAX_LINE_SPACING;
    app.navigate(&db, "settings");
    let (light, _) = app.themes();
    let mut ctx = Context::new(light);
    let mut window = Window::new(db, app);
    let mut target = Offscreen::new(480., 900., 1.).unwrap();
    ctx.frame(&mut target, &mut window);
    ctx.frame(&mut target, &mut window);
    let labels = ["正文字号", "减小正文字号", "28 pt", "增大正文字号", "会话列表密度", "紧凑", "标准", "舒适", "行距", "减小行距", "2.20", "增大行距"];
    let tree = ctx.accessibility();
    for label in labels {
        let (_, node) = tree.nodes.iter()
            .find(|(_, n)| n.value() == Some(label) || n.label() == Some(label))
            .unwrap_or_else(|| panic!("缺少字号/行距控件 {label}"));
        let rect = node.bounds().unwrap_or_else(|| panic!("{label} 缺少边界"));
        assert!(
            rect.x0 >= 0. && rect.x1 <= 480.,
            "480 宽度下 {label} 越界 {rect:?}"
        );
        if label == "正文字号" || label == "行距" {
            // 112 宽标签在 28pt 下也要保持单行，不挤成两行。
            assert!(rect.y1 - rect.y0 <= 40., "{label} 在 28pt 下换行了：{rect:?}");
        }
    }
    // 设置页原有配色网格在 480 下即会撑宽，与新字号无关；这里只确认新增字号/行距控件不越界。
}

#[test]
#[ignore = "生成字号与行距对照截图到 target/verification/phase9/"]
fn type_scale_snapshot() {
    use cpui::{Context, Offscreen};
    let answer = "## 排版检查\n第一段正文用来观察行距变化，它包含足够长的句子以便在窄列里自然换行，第二行应与第一行保持相同的行高等距。\n\n第二段包含 **加粗** 与 `行内代码`。\n\n- 列表项一\n- 列表项二\n\n```rust\nfn main() {\n    let value = 42;\n    println!(\"{value}\");\n}\n```";
    let sessions = serde_json::json!([{
        "title": "字号与行距样本",
        "archived": false,
        "turns": [{"question": "检查排版", "answer": answer, "provider": "pi", "usage": "", "session": "", "error": ""}]
    }]);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("target/verification/phase9");
    std::fs::create_dir_all(&dir).unwrap();
    for (dark, name) in [(false, "light"), (true, "dark")] {
        for (font_size, line_spacing, file) in [
            (Preferences::DEFAULT_FONT_SIZE, Preferences::DEFAULT_LINE_SPACING, "after"),
            (20, 1.8, "large"),
        ] {
            let db = Connection::open_in_memory().unwrap();
            store::init(&db).unwrap();
            store::put(&db, "aiChatSessions", &sessions).unwrap();
            let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
            app.prefs.reduce_motion = true;
            app.prefs.hide_pet = true;
            app.prefs.font_size = font_size;
            app.prefs.line_spacing = line_spacing;
            app.ai.assistant.open_chat(0);
            app.navigate(&db, "chat");
            let (light, night) = app.themes();
            let mut ctx = Context::new(if dark { night } else { light });
            let mut window = Window::new(db, app);
            let mut target = Offscreen::new(842., 660., 1.).unwrap();
            for _ in 0..3 { ctx.frame(&mut target, &mut window); }
            let snap = target.snapshot();
            let rgba: Vec<u8> = snap.pixels.iter().flat_map(|p| {
                let [a, r, g, b] = p.to_be_bytes();
                [r, g, b, a]
            }).collect();
            std::fs::write(dir.join(format!("{file}-{name}.png")), cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
        }
        // 设置页字体分组：展示字号与行距步进器。
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
        app.prefs.reduce_motion = true;
        app.prefs.hide_pet = true;
        app.navigate(&db, "settings");
        let (light, night) = app.themes();
        let mut ctx = Context::new(if dark { night } else { light });
        let mut window = Window::new(db, app);
        let mut target = Offscreen::new(1220., 1900., 1.).unwrap();
        for _ in 0..3 { ctx.frame(&mut target, &mut window); }
        let snap = target.snapshot();
        let rgba: Vec<u8> = snap.pixels.iter().flat_map(|p| {
            let [a, r, g, b] = p.to_be_bytes();
            [r, g, b, a]
        }).collect();
        std::fs::write(dir.join(format!("settings-{name}.png")), cpui_render::png::encode(snap.width, snap.height, &rgba)).unwrap();
    }
}
