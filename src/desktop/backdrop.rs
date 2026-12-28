mod pets;
pub(super) use pets::companion;
use super::sun::Sky;

use cpui::{
    Bitmap, Color, ColorStop, FillRule, GradientShape, LineCap, Path, Rect, Sizing, StrokeStyle, Theme,
    Ui,
};

/// 5 套剪纸背景，其余旧强调色下标统一复用松林。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SceneKind {
    ClearSky,    // 0：晴空（白云与远山）
    Midnight,    // 1：深夜（弯月、微星与黑灰群山）
    PineForest,  // 3 及其他旧强调色：绿色松林
    WarmCats,    // 9：暖杏猫猫（自然橘白猫与长尾）
    SeasideDogs, // 10：海风狗狗（清凉海边与自然白毛小狗）
}

impl SceneKind {
    fn from_theme(theme_index: usize) -> Self {
        match theme_index {
            0 => Self::ClearSky,
            1 => Self::Midnight,
            9 => Self::WarmCats,
            10 => Self::SeasideDogs,
            _ => Self::PineForest,
        }
    }
}

/// 分层剪纸配色组；暗色大底均保持中性偏黑（低饱和、不染蓝）。
struct Palette {
    bg: [Color; 3],
    accent_elem: Color,
    far_layer: Color,
    mid_layer: Color,
    near_layer: Color,
    detail_far: Color,
    detail_near: Color,
    highlight: Color,
}

impl Palette {
    fn resolve(kind: SceneKind, dark: bool, accent: Color) -> Self {
        match (kind, dark) {
            (SceneKind::ClearSky, false) => Self {
                bg: [Color::hex(0xe4f1fb), Color::hex(0xdcebf7), Color::hex(0xd4e5f3)],
                accent_elem: Color::hex(0xffffff),
                far_layer: Color::hex(0xc4d9ec).alpha(0.76),
                mid_layer: Color::hex(0xd5e5f2).alpha(0.86),
                near_layer: Color::hex(0xf2f7fc).alpha(0.94),
                detail_far: Color::hex(0x9ab7d2).alpha(0.45),
                detail_near: Color::hex(0x7399bb).alpha(0.48),
                highlight: Color::hex(0xffffff).alpha(0.88),
            },
            (SceneKind::ClearSky, true) => Self {
                bg: [Color::hex(0x111214), Color::hex(0x151618), Color::hex(0x1a1c1f)],
                accent_elem: Color::hex(0xd0d4da),
                far_layer: Color::hex(0x212327).alpha(0.82),
                mid_layer: Color::hex(0x272a2f).alpha(0.88),
                near_layer: Color::hex(0x1b1d20).alpha(0.94),
                detail_far: Color::hex(0x34383f).alpha(0.65),
                detail_near: Color::hex(0x424750).alpha(0.72),
                highlight: Color::hex(0x9ea4ae).alpha(0.28),
            },
            (SceneKind::Midnight, false) => Self {
                bg: [Color::hex(0xe7eaef), Color::hex(0xe0e4eb), Color::hex(0xd6dce5)],
                accent_elem: Color::hex(0x9aa4b5),
                far_layer: Color::hex(0xc5ccd8).alpha(0.80),
                mid_layer: Color::hex(0xd3d9e3).alpha(0.88),
                near_layer: Color::hex(0xf0f2f6).alpha(0.94),
                detail_far: Color::hex(0x959fb0).alpha(0.46),
                detail_near: Color::hex(0x727c8f).alpha(0.52),
                highlight: Color::hex(0xffffff).alpha(0.82),
            },
            (SceneKind::Midnight, true) => Self {
                bg: [Color::hex(0x0d0d0f), Color::hex(0x121215), Color::hex(0x17181b)],
                accent_elem: Color::hex(0xe2e4e8),
                far_layer: Color::hex(0x1d1e21).alpha(0.86),
                mid_layer: Color::hex(0x25262a).alpha(0.90),
                near_layer: Color::hex(0x18191c).alpha(0.96),
                detail_far: Color::hex(0x313338).alpha(0.76),
                detail_near: Color::hex(0x3e4047).alpha(0.82),
                highlight: Color::hex(0xcfd3da).alpha(0.32),
            },
            (SceneKind::WarmCats, false) => Self {
                bg: [Color::hex(0xfaf0e4), Color::hex(0xf4e4d2), Color::hex(0xecd6be)],
                accent_elem: Color::hex(0xd6a682),
                far_layer: Color::hex(0xe9d4be).alpha(0.78),
                mid_layer: Color::hex(0xf2e3d2).alpha(0.86),
                near_layer: Color::hex(0xfbf5ee).alpha(0.92),
                detail_far: Color::hex(0xc59d7e).alpha(0.36),
                detail_near: Color::hex(0xa67a5b).alpha(0.44),
                highlight: Color::hex(0xfffaf3).alpha(0.80),
            },
            (SceneKind::WarmCats, true) => Self {
                bg: [Color::hex(0x121010), Color::hex(0x171413), Color::hex(0x1d1816)],
                accent_elem: Color::hex(0xdcc6b4),
                far_layer: Color::hex(0x231e1c).alpha(0.80),
                mid_layer: Color::hex(0x2a2320).alpha(0.86),
                near_layer: Color::hex(0x1c1816).alpha(0.94),
                detail_far: Color::hex(0x3b302a).alpha(0.62),
                detail_near: Color::hex(0x4b3d35).alpha(0.68),
                highlight: Color::hex(0xa68975).alpha(0.24),
            },
            (SceneKind::SeasideDogs, false) => Self {
                bg: [Color::hex(0xe8f3fb), Color::hex(0xdeedf8), Color::hex(0xd2e5f4)],
                accent_elem: Color::hex(0x8db6d6),
                far_layer: Color::hex(0xbcd8ee).alpha(0.76),
                mid_layer: Color::hex(0xcde2f1).alpha(0.84),
                near_layer: Color::hex(0xeee7da).alpha(0.94),
                detail_far: Color::hex(0x88b0ce).alpha(0.46),
                detail_near: Color::hex(0xc9bca6).alpha(0.64),
                highlight: Color::hex(0xfafdff).alpha(0.86),
            },
            (SceneKind::SeasideDogs, true) => Self {
                bg: [Color::hex(0x101113), Color::hex(0x141618), Color::hex(0x191b1e)],
                accent_elem: Color::hex(0xcad0d6),
                far_layer: Color::hex(0x1e2226).alpha(0.82),
                mid_layer: Color::hex(0x252a2e).alpha(0.86),
                near_layer: Color::hex(0x22201d).alpha(0.94),
                detail_far: Color::hex(0x353b41).alpha(0.62),
                detail_near: Color::hex(0x3a3630).alpha(0.72),
                highlight: Color::hex(0x9ca4ac).alpha(0.28),
            },
            (SceneKind::PineForest, false) => Self {
                // 明暗背景都按选中强调色着色，保留浅色纸面与深色墨底的明度层级。
                bg: [
                    Color::hex(0xf5f7f6).mix(accent, 0.13),
                    Color::hex(0xeef2f0).mix(accent, 0.15),
                    Color::hex(0xe6ece9).mix(accent, 0.17),
                ],
                accent_elem: Color::hex(0x9aa8a2).mix(accent, 0.45),
                far_layer: Color::hex(0xcbd8d2).mix(accent, 0.25).alpha(0.82),
                mid_layer: Color::hex(0xdbe6e1).mix(accent, 0.20).alpha(0.86),
                near_layer: Color::hex(0xf8faf9).mix(accent, 0.10).alpha(0.92),
                detail_far: Color::hex(0x95a8a1).mix(accent, 0.35).alpha(0.42),
                detail_near: Color::hex(0x627871).mix(accent, 0.40).alpha(0.52),
                highlight: Color::hex(0xffffff).alpha(0.86),
            },
            (SceneKind::PineForest, true) => Self {
                bg: [
                    Color::hex(0x121314).mix(accent, 0.15),
                    Color::hex(0x17191a).mix(accent, 0.17),
                    Color::hex(0x1c1f20).mix(accent, 0.19),
                ],
                accent_elem: Color::hex(0xc4cfca).mix(accent, 0.40),
                far_layer: Color::hex(0x1e2321).mix(accent, 0.12).alpha(0.80),
                mid_layer: Color::hex(0x232927).mix(accent, 0.14).alpha(0.86),
                near_layer: Color::hex(0x181c1a).mix(accent, 0.14).alpha(0.92),
                detail_far: Color::hex(0x2a332f).mix(accent, 0.16).alpha(0.72),
                detail_near: Color::hex(0x34423c).mix(accent, 0.18).alpha(0.78),
                highlight: Color::hex(0x6b7c74).mix(accent, 0.35).alpha(0.28),
            },
        }
    }
}

/// 当前外观共用一组背景，换主题或材质时整组失效。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CacheKey {
    theme_index: usize,
    dark: bool,
    accent: u32,
    sky: Option<[u32; 3]>,
    glass: bool,
}

// 自选壁纸上的中性主题遮罩：普通页覆盖约 60% 内容底色，聊天页进一步加深/提亮保证文字与顶栏对比。
const CUSTOM_SCRIM: f32 = 0.60;
const CUSTOM_SCRIM_CHAT: f32 = 0.74;

/// 自定义壁纸遮罩色，单一来源供绘制与测试共用；浅色主题用亮底，深色主题用石墨底。
pub(super) fn custom_scrim(t: Theme, is_chat: bool) -> Color {
    t.background.alpha(if is_chat { CUSTOM_SCRIM_CHAT } else { CUSTOM_SCRIM })
}

/// 背景绘制参数：自定义本地壁纸与内置插画共用强度与模糊设置。
pub(super) struct Backdrop<'a> {
    pub custom: Option<&'a Bitmap>,
    pub strength: u8,
    pub blur: u8,
    pub viewport: (f32, f32),
}

/// 绘制固定在内容区底层的氛围背景，前景滚动面板在上方独立移动且不带走背景。
/// 背景位图按主题与状态离线预渲染一次并缓存，滚动重绘时只做像素拷贝。
pub(super) fn paint(ui: &mut Ui<'_>, theme_index: usize, glass: bool, is_chat: bool, sky: Option<Sky>, backdrop: Backdrop<'_>) {
    let strength = f32::from(backdrop.strength.min(100)) / 100.;
    let t = ui.theme();
    if let Some(bitmap) = backdrop.custom {
        if strength > 0.001 {
            let (vw, vh) = backdrop.viewport;
            let (bw, bh) = bitmap.size();
            let (bw, bh) = (bw as f32, bh as f32);
            // cover 平铺：按视口比例放大裁切，保持原图比例不变形。
            let scale = if bw > 0. && bh > 0. && vw > 0. && vh > 0. {
                (vw / bw).max(vh / bh)
            } else { 1. };
            let (w, h) = (bw * scale, bh * scale);
            let (x, y) = ((vw - w) * 0.5, (vh - h) * 0.5);
            let scrim = custom_scrim(t, is_chat);
            // 强度同时按比例控制壁纸与遮罩：0 时不绘制，100 时完整生效；透明像素仍透出主题底。
            ui.column().absolute().inset(0).overflow_hidden().opacity(strength).children(|ui| {
                ui.column().absolute().left(x).top(y).w(w).h(h).children(|ui| {
                    ui.image(bitmap).w(Sizing::FILL).h(Sizing::FILL);
                });
                ui.column().absolute().inset(0).bg(scrim).children(|_| {});
            });
        }
        return;
    }
    let dark = t.is_dark();
    let accent = t.accent;
    let key = CacheKey {
        theme_index,
        dark,
        accent: color_bits(accent),
        sky: sky.map(|s| s.background.map(color_bits)),
        glass,
    };
    // 每个槽只缓存当前模糊档位的一份最终位图：模糊时直接半分辨率渲染并模糊，
    // 不再同时常驻 960×640 原图与模糊副本；切换模糊档位时重新生成并替换旧位图。
    let bitmap = ui.local_mut(("desktop_backdrop", key), || [BackdropCache::default(), BackdropCache::default()], |images| {
        let blur = backdrop.blur.min(super::wallpaper::MAX_BLUR);
        let slot = &mut images[usize::from(is_chat)];
        if let Some((cached_blur, bitmap)) = &slot.image && *cached_blur == blur {
            return bitmap.clone();
        }
        let rendered = if blur == 0 {
            render_bitmap_sized(theme_index, dark, accent, glass, is_chat, (960., 640.), sky)
        } else {
            render_blurred_sized(theme_index, dark, accent, glass, is_chat, (960., 640.), blur, sky)
        };
        slot.image = Some((blur, rendered.clone()));
        rendered
    });
    let opacity = strength * if glass {
        // 滑杆控制底色覆盖率 t.background.a（1=偏实色，0=高透）；保留虚化插画与原生磨砂层次。
        let tint = 0.55 + 0.45 * t.background.a;
        if is_chat { tint * 0.68 } else { tint }
    } else if is_chat {
        0.74
    } else {
        1.0
    };

    ui.column()
        .absolute()
        .inset(0)
        .overflow_hidden()
        .opacity(opacity)
        .children(|ui| {
            ui.image(&bitmap).w(Sizing::FILL).h(Sizing::FILL);
        });
}

/// 为 140×70 设置预览卡片生成 280×140（2x）实际背景位图，复用主场景渲染逻辑；调用方负责缓存。
pub(super) fn preview(theme_index: usize, dark: bool) -> Bitmap {
    let entry = super::appearance::PALETTES[theme_index];
    let accent = Color::hex(if dark { entry.3 } else { entry.2 });
    render_bitmap_sized(theme_index, dark, accent, false, false, (280., 140.), None)
}

fn color_bits(c: Color) -> u32 {
    let to_u8 = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    (to_u8(c.r) << 24) | (to_u8(c.g) << 16) | (to_u8(c.b) << 8) | to_u8(c.a)
}

#[cfg(test)]
fn render_bitmap(
    theme_index: usize,
    dark: bool,
    accent: Color,
    glass: bool,
    is_chat: bool,
) -> Bitmap {
    render_bitmap_sized(theme_index, dark, accent, glass, is_chat, (960., 640.), None)
}

// 磨砂态基础位图保持半透明输出，让原生磨砂与主题薄纱仍能透出。
const GLASS_ALPHA: u16 = 150;

#[derive(Default)]
struct BackdropCache {
    image: Option<(u8, Bitmap)>,
}

/// 模糊态按半分辨率渲染后模糊，只返回一份最终位图，调用方缓存这份即可。
fn render_blurred_sized(
    theme_index: usize,
    dark: bool,
    accent: Color,
    glass: bool,
    is_chat: bool,
    (width, height): (f32, f32),
    blur: u8,
    sky: Option<Sky>,
) -> Bitmap {
    let (w, h) = ((width as u32 / 2).max(1), (height as u32 / 2).max(1));
    let base = render_bitmap_sized(theme_index, dark, accent, glass, is_chat, (w as f32, h as f32), sky);
    let rgba = super::wallpaper::blur_rgba(w, h, base.rgba(), (f32::from(blur) * 0.5).max(0.5));
    Bitmap::from_rgba(w, h, rgba).expect("生成模糊背景位图失败")
}

fn render_bitmap_sized(
    theme_index: usize,
    dark: bool,
    accent: Color,
    glass: bool,
    is_chat: bool,
    (width, height): (f32, f32),
    sky: Option<Sky>,
) -> Bitmap {
    let kind = SceneKind::from_theme(theme_index);
    let mut palette = Palette::resolve(kind, dark, accent);
    if let Some(sky) = sky { palette.bg = sky.background; }

    struct Scene {
        kind: SceneKind,
        palette: Palette,
        dark: bool,
        is_chat: bool,
        width: f32,
        height: f32,
    }
    impl cpui::App for Scene {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.canvas(self.width, self.height).paint(|p| {
                draw_scene(p, self.kind, &self.palette, self.dark, self.is_chat);
            });
        }
    }

    let mut target = cpui::Offscreen::new(width, height, 1.)
        .expect("初始化背景离屏画布失败")
        .transparent(false);
    let mut ctx = cpui::Context::new(if dark { cpui::Theme::dark() } else { cpui::Theme::light() });
    let mut scene = Scene {
        kind,
        palette,
        dark,
        is_chat,
        width,
        height,
    };
    // 第一帧完成布局，第二帧拿到非零画布尺寸并提交全部矢量命令。
    ctx.frame(&mut target, &mut scene);
    ctx.frame(&mut target, &mut scene);

    let snap = target.snapshot();
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        // 透明离屏快照是预乘色，Bitmap 接收直通色，直接复制会让浅色背景发灰。
        let [a, r, g, b] = px.to_be_bytes();
        let mut color = [r, g, b, a];
        if a != 0 && a != 255 {
            let alpha = u32::from(a);
            for c in &mut color[..3] {
                *c = ((u32::from(*c) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
        rgba.extend_from_slice(&color);
    }
    if glass {
        for px in rgba.chunks_exact_mut(4) {
            px[3] = (u16::from(px[3]) * GLASS_ALPHA / 255) as u8;
        }
    }
    Bitmap::from_rgba(snap.width, snap.height, rgba).expect("生成背景位图失败")
}

fn draw_scene(
    p: &mut cpui::Painter<'_>,
    kind: SceneKind,
    pal: &Palette,
    dark: bool,
    is_chat: bool,
) {
    let (w, h) = p.size();
    if w < 10. || h < 10. {
        return;
    }
    let full = Rect::new(0., 0., w, h);

    let stops = [
        ColorStop::new(pal.bg[0], 0.0),
        ColorStop::new(pal.bg[1], 0.56),
        ColorStop::new(pal.bg[2], 1.0),
    ];
    p.fill_gradient(full, 0., GradientShape::Linear(180.), &stops);

    // 暗色顶部加极轻中性微光，避免把深色大底染蓝。
    if dark {
        let glow = Color::hex(0xffffff).alpha(if is_chat { 0.03 } else { 0.04 });
        let stops = [ColorStop::new(glow, 0.0), ColorStop::new(glow.alpha(0.0), 1.0)];
        p.fill_gradient(Rect::new(0., 0., w, h * 0.36), 0., GradientShape::Linear(180.), &stops);
    }

    let u = unit(w, h);
    match kind {
        SceneKind::ClearSky => draw_clear_sky(p, w, h, u, pal, dark, is_chat),
        SceneKind::Midnight => draw_midnight(p, w, h, u, pal, dark, is_chat),
        SceneKind::PineForest => draw_pine_forest(p, w, h, u, pal, dark, is_chat),
        SceneKind::WarmCats => draw_warm_cats(p, w, h, u, pal, dark, is_chat),
        SceneKind::SeasideDogs => draw_seaside_dogs(p, w, h, u, pal, dark, is_chat),
    }
}

/// 相对 960×640 的等比尺度；280×140 等宽扁预览略微抬高尺度以保留前景辨识度。
fn unit(w: f32, h: f32) -> f32 {
    if w <= 360. && h < w * 0.6 {
        (w / 960.) * 1.15
    } else {
        (w / 960.).min(h / 640.)
    }
}

/// 0：晴空 —— 柔和日光、白云、远山与底部靠边低云圆树。
fn draw_clear_sky(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    u: f32,
    pal: &Palette,
    dark: bool,
    is_chat: bool,
) {
    let sun_alpha = if dark { 0.08 } else { 0.42 };
    fill_circle(p, w * 0.87, h * 0.14, 60. * u, pal.highlight.alpha(sun_alpha * 0.45));
    fill_circle(p, w * 0.87, h * 0.14, 30. * u, pal.highlight.alpha(sun_alpha));

    let cloud_alpha = if dark {
        if is_chat { 0.12 } else { 0.18 }
    } else if is_chat {
        0.52
    } else {
        0.78
    };
    let cloud_col = pal.accent_elem.alpha(cloud_alpha);
    let cloud_soft = pal.accent_elem.alpha(cloud_alpha * 0.65);
    for &(nx, ny, span, strong) in &[
        (0.11, 0.12, 74., true),
        (0.36, 0.08, 52., false),
        (0.72, 0.10, 62., false),
        (0.91, 0.24, 58., true),
        (0.06, 0.46, 48., false),
    ] {
        draw_cloud(p, w * nx, h * ny, span * u, if strong { cloud_col } else { cloud_soft });
    }

    let band_h = h * if is_chat { 0.16 } else { 0.23 };
    let base_y = h - band_h;
    fill_ridge(
        p,
        w,
        h,
        base_y,
        band_h,
        &[
            (0.0, 0.30),
            (0.12, 0.05),
            (0.27, 0.38),
            (0.46, 0.24),
            (0.64, 0.42),
            (0.82, 0.06),
            (0.94, 0.28),
            (1.0, 0.18),
        ],
        pal.far_layer,
    );
    fill_wave_band(
        p,
        w,
        h,
        base_y + band_h * 0.48,
        [
            (0.18, base_y + band_h * 0.26, 0.34, base_y + band_h * 0.62, 0.54, base_y + band_h * 0.46),
            (0.74, base_y + band_h * 0.30, 0.88, base_y + band_h * 0.52, 1.00, base_y + band_h * 0.38),
        ],
        pal.mid_layer,
    );
    fill_wave_band(
        p,
        w,
        h,
        h - 54. * u,
        [
            (0.22, h - 68. * u, 0.44, h - 30. * u, 0.68, h - 46. * u),
            (0.84, h - 56. * u, 0.93, h - 40. * u, 1.00, h - 48. * u),
        ],
        pal.near_layer,
    );

    let low_cloud = pal.highlight.alpha(if dark { 0.16 } else { 0.72 });
    draw_cloud(p, w * 0.14, h - 18. * u, 44. * u, low_cloud);
    draw_cloud(p, w * 0.86, h - 16. * u, 48. * u, low_cloud);
    let tree_s = (if is_chat { 0.78 } else { 1.0 }) * u;
    for &(nx, ny_off, sz) in &[(0.045, 16., 32.), (0.095, 12., 24.), (0.91, 14., 28.), (0.96, 18., 35.)] {
        draw_round_tree(p, w * nx, h - ny_off * u, sz * tree_s, pal.detail_near, pal.detail_far);
    }

    let bird_col = pal.detail_near.alpha(if dark { 0.45 } else { 0.52 });
    for &(nx, ny, span) in &[(0.21, 0.17, 10.), (0.245, 0.145, 7.5), (0.79, 0.21, 9.)] {
        draw_bird(p, w * nx, h * ny, span * u, bird_col);
    }
}

/// 1：深夜 —— 弯月、微星、黑灰群山与底部靠边夜松。
fn draw_midnight(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    u: f32,
    pal: &Palette,
    dark: bool,
    is_chat: bool,
) {
    let (mx, my, mr) = (w * 0.875, h * 0.135, 25. * u);
    let halo = if dark { 0.08 } else { 0.22 };
    fill_circle(p, mx, my, mr * 1.9, pal.accent_elem.alpha(halo * 0.55));
    fill_circle(p, mx, my, mr * 1.35, pal.accent_elem.alpha(halo));
    draw_crescent(p, mx, my, mr, pal.accent_elem.alpha(if dark { 0.82 } else { 0.72 }));

    const STARS: &[(f32, f32, f32, bool)] = &[
        (0.05, 0.09, 5.2, true),
        (0.11, 0.18, 2.0, false),
        (0.18, 0.07, 1.8, false),
        (0.28, 0.12, 4.4, true),
        (0.41, 0.06, 1.7, false),
        (0.55, 0.09, 2.1, false),
        (0.67, 0.07, 4.8, true),
        (0.76, 0.16, 1.9, false),
        (0.94, 0.24, 4.2, true),
        (0.04, 0.36, 2.0, false),
        (0.96, 0.42, 1.9, false),
        (0.07, 0.64, 4.5, true),
        (0.93, 0.62, 4.6, true),
        (0.03, 0.80, 2.2, false),
        (0.96, 0.78, 2.0, false),
    ];
    let star_alpha = if dark {
        if is_chat { 0.36 } else { 0.52 }
    } else if is_chat {
        0.34
    } else {
        0.48
    };
    for &(nx, ny, r, four_point) in STARS {
        if four_point {
            draw_four_star(p, w * nx, h * ny, r * u, pal.accent_elem.alpha(star_alpha));
        } else {
            fill_circle(p, w * nx, h * ny, r * u, pal.accent_elem.alpha(star_alpha * 0.78));
        }
    }

    let band_h = h * if is_chat { 0.17 } else { 0.25 };
    let base_y = h - band_h;
    fill_ridge(
        p,
        w,
        h,
        base_y,
        band_h,
        &[
            (0.0, 0.36),
            (0.09, 0.04),
            (0.21, 0.38),
            (0.34, 0.22),
            (0.50, 0.46),
            (0.66, 0.18),
            (0.79, 0.36),
            (0.91, 0.03),
            (1.0, 0.26),
        ],
        pal.far_layer,
    );

    // 远峰月光侧脊，强化剪纸折面感
    let facet_col = pal.highlight.alpha(if dark { 0.14 } else { 0.34 });
    for &(px, py, sx, sy) in &[(0.09, 0.04, 0.145, 0.21), (0.66, 0.18, 0.72, 0.27), (0.91, 0.03, 0.955, 0.15)] {
        let mut facet = Path::new();
        facet
            .move_to(w * px, base_y + band_h * py)
            .line_to(w * sx, base_y + band_h * sy)
            .line_to(w * (px + 0.015), base_y + band_h * (sy + 0.06))
            .close();
        p.fill_path(&facet, FillRule::NonZero, facet_col);
    }

    fill_ridge(
        p,
        w,
        h,
        base_y,
        band_h,
        &[
            (0.0, 0.56),
            (0.15, 0.32),
            (0.31, 0.60),
            (0.56, 0.48),
            (0.75, 0.28),
            (0.88, 0.54),
            (1.0, 0.38),
        ],
        pal.mid_layer,
    );
    fill_ridge(
        p,
        w,
        h,
        h - 60. * u,
        60. * u,
        &[
            (0.0, 0.10),
            (0.12, 0.36),
            (0.24, 0.04),
            (0.42, 0.50),
            (0.62, 0.30),
            (0.78, 0.07),
            (0.90, 0.40),
            (1.0, 0.16),
        ],
        pal.near_layer,
    );

    let s = (if is_chat { 0.76 } else { 1.0 }) * u;
    for &(nx, ny_off, sz) in &[
        (0.035, 10., 46.),
        (0.085, 8., 34.),
        (0.145, 6., 24.),
        (0.86, 6., 26.),
        (0.915, 9., 38.),
        (0.965, 11., 48.),
    ] {
        draw_pine(p, w * nx, h - ny_off * u, sz * s, pal.detail_near, pal.highlight.alpha(0.32));
    }

    let lamp = Color::hex(0xebd49c).alpha(if dark { 0.56 } else { 0.42 });
    fill_circle(p, w * 0.19, h - 18. * u, 2.2 * u, lamp);
    fill_circle(p, w * 0.202, h - 16. * u, 1.5 * u, lamp.alpha(0.38));
    fill_circle(p, w * 0.81, h - 19. * u, 2.0 * u, lamp);
}

/// 3 及其他旧强调色：绿色松林 —— 保留原有雪花与双层松坡剪纸风。
fn draw_pine_forest(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    u: f32,
    pal: &Palette,
    dark: bool,
    is_chat: bool,
) {
    draw_flakes(p, w, h, u, dark, pal.accent_elem, is_chat);

    let band_h = h * if is_chat { 0.15 } else { 0.22 };
    let base_y = h - band_h;
    let tree_s = (if is_chat { 0.74 } else { 1.0 }) * u;

    fill_wave_band(
        p,
        w,
        h,
        base_y + band_h * 0.42,
        [
            (0.22, base_y + band_h * 0.14, 0.42, base_y + band_h * 0.48, 0.64, base_y + band_h * 0.26),
            (0.80, base_y + band_h * 0.12, 0.92, base_y + band_h * 0.34, 1.00, base_y + band_h * 0.24),
        ],
        pal.far_layer,
    );
    for &(nx, ny_frac, sz) in &[
        (0.05, 0.50, 34.),
        (0.11, 0.42, 42.),
        (0.17, 0.46, 30.),
        (0.78, 0.42, 32.),
        (0.86, 0.38, 44.),
        (0.94, 0.46, 36.),
    ] {
        draw_pine(p, w * nx, base_y + band_h * ny_frac, sz * tree_s, pal.detail_far, pal.highlight.alpha(0.45));
    }

    fill_wave_band(
        p,
        w,
        h,
        base_y + band_h * 0.64,
        [
            (0.26, base_y + band_h * 0.48, 0.50, base_y + band_h * 0.78, 0.76, base_y + band_h * 0.54),
            (0.88, base_y + band_h * 0.44, 0.95, base_y + band_h * 0.58, 1.00, base_y + band_h * 0.52),
        ],
        pal.near_layer,
    );
    for &(nx, ny_off, sz) in &[
        (0.032, 10., 54.),
        (0.088, 7., 42.),
        (0.16, 6., 28.),
        (0.81, 6., 30.),
        (0.90, 8., 48.),
        (0.965, 11., 56.),
    ] {
        draw_pine(p, w * nx, h - ny_off * u, sz * tree_s, pal.detail_near, pal.highlight);
    }
}

/// 9：暖杏猫猫 —— 暖阳柔丘与底部 58px 内的几只自然橘白猫。
fn draw_warm_cats(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    u: f32,
    pal: &Palette,
    dark: bool,
    is_chat: bool,
) {
    let sun_alpha = if dark { 0.08 } else { 0.36 };
    fill_circle(p, w * 0.13, h * 0.14, 48. * u, pal.highlight.alpha(sun_alpha * 0.5));
    fill_circle(p, w * 0.13, h * 0.14, 24. * u, pal.highlight.alpha(sun_alpha));

    let dot_alpha = if dark {
        if is_chat { 0.10 } else { 0.15 }
    } else if is_chat {
        0.16
    } else {
        0.24
    };
    for &(nx, ny, r) in &[
        (0.06, 0.28, 3.2),
        (0.18, 0.21, 2.2),
        (0.78, 0.14, 3.0),
        (0.89, 0.22, 2.5),
        (0.94, 0.42, 3.4),
        (0.05, 0.58, 2.6),
        (0.92, 0.66, 2.8),
    ] {
        fill_circle(p, w * nx, h * ny, r * u, pal.accent_elem.alpha(dot_alpha));
    }

    let band_h = h * if is_chat { 0.16 } else { 0.23 };
    let base_y = h - band_h;
    fill_wave_band(
        p,
        w,
        h,
        base_y + band_h * 0.34,
        [
            (0.24, base_y + band_h * 0.10, 0.46, base_y + band_h * 0.46, 0.68, base_y + band_h * 0.22),
            (0.84, base_y + band_h * 0.08, 0.94, base_y + band_h * 0.28, 1.00, base_y + band_h * 0.20),
        ],
        pal.far_layer,
    );
    fill_wave_band(
        p,
        w,
        h,
        base_y + band_h * 0.56,
        [
            (0.28, base_y + band_h * 0.36, 0.54, base_y + band_h * 0.66, 0.80, base_y + band_h * 0.44),
            (0.90, base_y + band_h * 0.36, 0.96, base_y + band_h * 0.48, 1.00, base_y + band_h * 0.44),
        ],
        pal.mid_layer,
    );

    let s = (if is_chat { 0.78 } else { 1.0 }) * u;
    draw_round_tree(p, w * 0.04, base_y + band_h * 0.56, 36. * s, pal.detail_far, pal.detail_far);
    draw_round_tree(p, w * 0.955, base_y + band_h * 0.46, 40. * s, pal.detail_far, pal.detail_far);

    fill_wave_band(
        p,
        w,
        h,
        h - 54. * u,
        [
            (0.25, h - 64. * u, 0.52, h - 38. * u, 0.76, h - 50. * u),
            (0.88, h - 56. * u, 0.95, h - 46. * u, 1.00, h - 50. * u),
        ],
        pal.near_layer,
    );
    pets::draw_cats(p, w, h, u, dark, is_chat);
}

/// 10：海风狗狗 —— 清凉海天、白浪、暖米沙滩与底部 58px 内的自然白毛小狗。
fn draw_seaside_dogs(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    u: f32,
    pal: &Palette,
    dark: bool,
    is_chat: bool,
) {
    let cloud_alpha = if dark { 0.14 } else { 0.72 };
    draw_cloud(p, w * 0.12, h * 0.11, 64. * u, pal.highlight.alpha(cloud_alpha));
    draw_cloud(p, w * 0.84, h * 0.13, 70. * u, pal.highlight.alpha(cloud_alpha * 0.85));
    let gull = pal.detail_far.alpha(if dark { 0.50 } else { 0.62 });
    draw_bird(p, w * 0.72, h * 0.16, 9. * u, gull);
    draw_bird(p, w * 0.76, h * 0.19, 6.8 * u, gull);

    let sea_top = h * if is_chat { 0.83 } else { 0.78 };
    let mut sea = Path::new();
    sea.move_to(0., h)
        .line_to(0., sea_top)
        .cubic_to(w * 0.25, sea_top - 6. * u, w * 0.55, sea_top + 6. * u, w, sea_top - 2. * u)
        .line_to(w, h)
        .close();
    p.fill_path(&sea, FillRule::NonZero, pal.far_layer);
    draw_lighthouse(p, w * 0.935, sea_top + 2. * u, 28. * u, pal.detail_far, pal.highlight);

    let wave_y = h - 76. * u;
    fill_wave_band(
        p,
        w,
        h,
        wave_y,
        [
            (0.18, wave_y - 12. * u, 0.36, wave_y + 10. * u, 0.54, wave_y - 2. * u),
            (0.72, wave_y - 14. * u, 0.88, wave_y + 8. * u, 1.00, wave_y - 4. * u),
        ],
        pal.mid_layer,
    );

    let mut foam = Path::new();
    foam.move_to(0., h - 54. * u)
        .cubic_to(w * 0.20, h - 64. * u, w * 0.42, h - 42. * u, w * 0.64, h - 54. * u)
        .cubic_to(w * 0.82, h - 62. * u, w * 0.92, h - 48. * u, w, h - 54. * u);
    p.stroke_path(
        &foam,
        StrokeStyle::new(3.2 * u).cap(LineCap::Round),
        pal.highlight.alpha(if dark { 0.26 } else { 0.82 }),
    );

    fill_wave_band(
        p,
        w,
        h,
        h - 50. * u,
        [
            (0.22, h - 60. * u, 0.44, h - 38. * u, 0.68, h - 48. * u),
            (0.84, h - 56. * u, 0.94, h - 44. * u, 1.00, h - 48. * u),
        ],
        pal.near_layer,
    );
    for &(nx, ny_off) in &[(0.15, 7.), (0.48, 8.), (0.83, 7.)] {
        let mut arc = Path::new();
        arc.move_to(w * nx - 6. * u, h - ny_off * u)
            .quad_to(w * nx, h - (ny_off + 3.5) * u, w * nx + 6. * u, h - ny_off * u);
        p.stroke_path(&arc, StrokeStyle::new(1.5 * u).cap(LineCap::Round), pal.detail_near);
    }

    pets::draw_dogs(p, w, h, u, dark, is_chat);
}

// ---------------------------------------------------------------------------
// 通用剪纸矢量构件
// ---------------------------------------------------------------------------

/// 填充由两段三次贝塞尔围成的波浪形地平线剪纸层。
fn fill_wave_band(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    start_y: f32,
    segs: [(f32, f32, f32, f32, f32, f32); 2],
    color: Color,
) {
    let mut path = Path::new();
    path.move_to(0., h).line_to(0., start_y);
    for (c1x, c1y, c2x, c2y, ex, ey) in segs {
        path.cubic_to(w * c1x, c1y, w * c2x, c2y, w * ex, ey);
    }
    path.line_to(w, h).close();
    p.fill_path(&path, FillRule::NonZero, color);
}

/// 填充折线山脊剪纸层（点集为相对宽高的 (nx, ny_frac)）。
fn fill_ridge(
    p: &mut cpui::Painter<'_>,
    w: f32,
    h: f32,
    base_y: f32,
    band_h: f32,
    pts: &[(f32, f32)],
    color: Color,
) {
    let mut path = Path::new();
    path.move_to(0., h);
    for &(nx, ny_frac) in pts {
        path.line_to(w * nx, base_y + band_h * ny_frac);
    }
    path.line_to(w, h).close();
    p.fill_path(&path, FillRule::NonZero, color);
}

fn fill_circle(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, r: f32, color: Color) {
    p.rounded(Rect::new(cx - r, cy - r, r * 2., r * 2.), r, color);
}

fn draw_cloud(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, span: f32, color: Color) {
    let h = span * 0.34;
    let mut cloud = Path::new();
    cloud
        .move_to(cx - span * 0.50, cy + h * 0.5)
        .cubic_to(cx - span * 0.54, cy - h * 0.12, cx - span * 0.36, cy - h * 0.44, cx - span * 0.22, cy - h * 0.24)
        .cubic_to(cx - span * 0.14, cy - h * 0.95, cx + span * 0.16, cy - h * 0.92, cx + span * 0.22, cy - h * 0.22)
        .cubic_to(cx + span * 0.38, cy - h * 0.36, cx + span * 0.54, cy - h * 0.05, cx + span * 0.48, cy + h * 0.5)
        .close();
    p.fill_path(&cloud, FillRule::NonZero, color);
}

/// 闭合月牙路径，兼容毛玻璃半透明背景。
fn draw_crescent(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, r: f32, color: Color) {
    let mut moon = Path::new();
    moon.move_to(cx + r * 0.28, cy - r * 0.94)
        .cubic_to(cx - r * 0.85, cy - r * 0.86, cx - r * 0.98, cy + r * 0.72, cx + r * 0.36, cy + r * 0.92)
        .cubic_to(cx - r * 0.28, cy + r * 0.56, cx - r * 0.32, cy - r * 0.52, cx + r * 0.28, cy - r * 0.94)
        .close();
    p.fill_path(&moon, FillRule::NonZero, color);
}

fn draw_four_star(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, r: f32, color: Color) {
    let inner = r * 0.24;
    let mut star = Path::new();
    star.move_to(cx, cy - r)
        .quad_to(cx + inner, cy - inner, cx + r, cy)
        .quad_to(cx + inner, cy + inner, cx, cy + r)
        .quad_to(cx - inner, cy + inner, cx - r, cy)
        .quad_to(cx - inner, cy - inner, cx, cy - r)
        .close();
    p.fill_path(&star, FillRule::NonZero, color);
}

fn draw_bird(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, span: f32, color: Color) {
    let mut bird = Path::new();
    bird.move_to(cx - span, cy + span * 0.18)
        .quad_to(cx - span * 0.45, cy - span * 0.36, cx, cy + span * 0.08)
        .quad_to(cx + span * 0.45, cy - span * 0.36, cx + span, cy + span * 0.18);
    p.stroke_path(&bird, StrokeStyle::new((span * 0.16).max(1.0)).cap(LineCap::Round), color);
}

fn draw_round_tree(p: &mut cpui::Painter<'_>, cx: f32, bottom_y: f32, height: f32, crown: Color, trunk: Color) {
    let tw = (height * 0.11).max(1.8);
    let th = height * 0.34;
    p.rounded(Rect::new(cx - tw * 0.5, bottom_y - th, tw, th), tw * 0.5, trunk);
    let r = height * 0.36;
    fill_circle(p, cx, bottom_y - th - r * 0.65, r, crown);
    fill_circle(p, cx - r * 0.42, bottom_y - th - r * 0.32, r * 0.68, crown);
    fill_circle(p, cx + r * 0.44, bottom_y - th - r * 0.36, r * 0.64, crown);
}

fn draw_lighthouse(p: &mut cpui::Painter<'_>, cx: f32, base_y: f32, height: f32, body: Color, light: Color) {
    let (w_bot, w_top) = (height * 0.28, height * 0.16);
    let mut tower = Path::new();
    tower
        .move_to(cx - w_bot * 0.5, base_y)
        .line_to(cx - w_top * 0.5, base_y - height * 0.78)
        .line_to(cx + w_top * 0.5, base_y - height * 0.78)
        .line_to(cx + w_bot * 0.5, base_y)
        .close();
    p.fill_path(&tower, FillRule::NonZero, body);
    p.rounded(
        Rect::new(cx - w_top * 0.65, base_y - height * 0.90, w_top * 1.3, height * 0.12),
        1.0,
        light.alpha(0.75),
    );
    let mut roof = Path::new();
    roof.move_to(cx, base_y - height)
        .line_to(cx - w_top * 0.75, base_y - height * 0.89)
        .line_to(cx + w_top * 0.75, base_y - height * 0.89)
        .close();
    p.fill_path(&roof, FillRule::NonZero, body);
}

fn draw_flakes(p: &mut cpui::Painter<'_>, w: f32, h: f32, u: f32, dark: bool, base: Color, is_chat: bool) {
    const FLAKES: &[(f32, f32, f32, bool)] = &[
        (0.06, 0.11, 5.5, true),
        (0.14, 0.24, 2.2, false),
        (0.22, 0.08, 3.0, false),
        (0.31, 0.34, 4.8, true),
        (0.42, 0.14, 2.4, false),
        (0.53, 0.27, 2.0, false),
        (0.64, 0.10, 5.2, true),
        (0.75, 0.22, 2.6, false),
        (0.84, 0.13, 4.5, true),
        (0.93, 0.28, 2.5, false),
        (0.09, 0.48, 2.8, false),
        (0.18, 0.62, 5.0, true),
        (0.28, 0.54, 2.1, false),
        (0.71, 0.46, 2.4, false),
        (0.82, 0.58, 5.4, true),
        (0.91, 0.44, 2.2, false),
        (0.04, 0.74, 3.2, false),
        (0.95, 0.71, 4.6, true),
        (0.47, 0.68, 2.0, false),
        (0.60, 0.76, 2.6, false),
    ];

    let dot_alpha = if dark {
        if is_chat { 0.10 } else { 0.14 }
    } else if is_chat {
        0.18
    } else {
        0.24
    };
    let star_alpha = if dark {
        if is_chat { 0.11 } else { 0.15 }
    } else if is_chat {
        0.22
    } else {
        0.30
    };

    for &(nx, ny, raw_r, is_star) in FLAKES {
        let (cx, cy) = (w * nx, h * ny);
        let r = (raw_r * u).max(1.2);
        if is_star {
            let color = base.alpha(star_alpha);
            let (dx, dy) = (r * 0.866, r * 0.5);
            let sw = (1.0 * u).max(0.7);
            p.line((cx, cy - r), (cx, cy + r), sw, color);
            p.line((cx - dx, cy - dy), (cx + dx, cy + dy), sw, color);
            p.line((cx - dx, cy + dy), (cx + dx, cy - dy), sw, color);
            fill_circle(p, cx, cy, (1.1 * u).max(0.7), base.alpha(star_alpha * 1.15));
        } else {
            let color = if dark { base.alpha(dot_alpha) } else { Color::hex(0xffffff).alpha(0.68) };
            fill_circle(p, cx, cy, r, color);
        }
    }
}

/// 三层几何松树，树尖带柔和积雪高光。
fn draw_pine(p: &mut cpui::Painter<'_>, cx: f32, bottom_y: f32, height: f32, body: Color, cap: Color) {
    let trunk_w = (height * 0.11).max(2.0);
    let trunk_h = height * 0.18;
    p.rounded(
        Rect::new(cx - trunk_w * 0.5, bottom_y - trunk_h, trunk_w, trunk_h),
        1.0,
        body.alpha((body.a * 0.85).min(1.0)),
    );

    let crown_bottom = bottom_y - trunk_h * 0.7;
    let crown_h = height * 0.86;
    for (start_f, top_f, half_w_f) in [(0.0, 0.44, 0.46), (0.28, 0.72, 0.36), (0.56, 1.0, 0.25)] {
        let (y0, y1, hw) = (crown_bottom - crown_h * start_f, crown_bottom - crown_h * top_f, height * half_w_f);
        let mut tri = Path::new();
        tri.move_to(cx, y1).line_to(cx - hw, y0).line_to(cx + hw, y0).close();
        p.fill_path(&tri, FillRule::NonZero, body);
    }

    let tip_y = crown_bottom - crown_h;
    let (snow_h, snow_w) = (crown_h * 0.19, height * 0.11);
    let mut snow = Path::new();
    snow.move_to(cx, tip_y)
        .line_to(cx - snow_w, tip_y + snow_h)
        .quad_to(cx, tip_y + snow_h * 0.78, cx + snow_w, tip_y + snow_h)
        .close();
    p.fill_path(&snow, FillRule::NonZero, cap);
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::wallpaper::{blur_bitmap, DEFAULT_BLUR};
    use std::time::Instant;

    fn accent_of(id: usize, dark: bool) -> Color {
        let entry = super::super::appearance::PALETTES[id];
        Color::hex(if dark { entry.3 } else { entry.2 })
    }

    #[test]
    fn backdrop_bitmap_is_cached_and_scroll_redraw_stays_fast() {
        let light = render_bitmap(0, false, accent_of(0, false), false, false);
        let dark = render_bitmap(0, true, accent_of(0, true), false, false);
        let glass = render_bitmap(0, false, accent_of(0, false), true, false);
        assert_eq!(light.size(), (960, 640));
        assert_eq!(dark.size(), (960, 640));
        assert_eq!(glass.size(), (960, 640));
        assert_eq!(light.rgba()[3], 255);
        assert!(glass.rgba()[3] < 160, "毛玻璃背景不应铺满不透明像素，实际 alpha={}", glass.rgba()[3]);
        // 磨砂态保留虚化插画：基础位图半透明，按默认模糊量摊平后仍保留插画色块。
        for &(id, dark_mode) in &[(0usize, false), (1, true), (3, false), (9, false), (10, false), (10, true)] {
            let frosted = render_bitmap(id, dark_mode, accent_of(id, dark_mode), true, false);
            assert_eq!(frosted.size(), (960, 640));
            assert!(frosted.rgba()[3] < 160, "主题 {id} 磨砂底图应保持半透明");
            let blurred = blur_bitmap(&frosted, DEFAULT_BLUR);
            assert_eq!(blurred.size(), (480, 320));
            assert!(blurred.rgba()[3] < 160, "主题 {id} 模糊后应保持半透明叠加");
            // 底部 29px（对应原底部 58px）仍有插画色差，不是纯色微光。
            let row = (309 * 480 * 4)..(310 * 480 * 4);
            let pixels = &blurred.rgba()[row];
            let jump = pixels
                .chunks_exact(4)
                .zip(pixels.chunks_exact(4).skip(1))
                .map(|(a, b)| a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2])))
                .max()
                .unwrap_or(0);
            assert!(jump >= 1, "主题 {id}(dark={dark_mode}) 磨砂虚化后不应退化为纯色");
            // 动物主题对比校验：非毛玻璃底部 58px 确实有动物剪纸跳变。
            if matches!(id, 9 | 10) && !dark_mode {
                let solid = render_bitmap(id, dark_mode, accent_of(id, dark_mode), false, false);
                let solid_row = &solid.rgba()[(618 * 960 * 4)..(619 * 960 * 4)];
                let solid_jump = solid_row
                    .chunks_exact(4)
                    .zip(solid_row.chunks_exact(4).skip(4))
                    .map(|(a, b)| a[0].abs_diff(b[0]).max(a[1].abs_diff(b[1])).max(a[2].abs_diff(b[2])))
                    .max()
                    .unwrap_or(0);
                assert!(solid_jump >= 16, "非毛玻璃主题 {id} 应保留动物剪纸轮廓，实际跳变={solid_jump}");
            }
            // 中部采样检查：深色保持中性偏黑不染蓝。
            let mid = &blurred.rgba()[((160 * 480 + 240) * 4)..][..4];
            if dark_mode {
                assert!(
                    mid[2] as i32 - mid[0] as i32 <= 10,
                    "深色磨砂插画应保持中性偏黑，实际 RGBA={mid:?}"
                );
            }
        }
        let top_px = &light.rgba()[0..4];
        let bot_idx = ((640 - 4) * 960 + 480) * 4;
        assert_ne!(top_px, &light.rgba()[bot_idx..bot_idx + 4]);

        struct ScrollBench {
            scroll_step: f32,
        }
        impl cpui::App for ScrollBench {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let t = ui.theme();
                ui.column().fill().overflow_hidden().children(|ui| {
                    paint(ui, 0, false, false, None, Backdrop { custom: None, strength: 100, blur: 0, viewport: (1000., 700.) });
                    ui.column().fill().px(24).pt(16).pb(16).children(|ui| {
                        ui.scroll().fill().gap(12).children(|ui| {
                            for i in 0..24 {
                                ui.column()
                                    .w_fill()
                                    .h(68)
                                    .bg(t.surface.alpha(0.96))
                                    .rounded(12)
                                    .border(1, t.border)
                                    .p(12)
                                    .children(|ui| {
                                        ui.text(format!("滚动面板 #{i}"));
                                    });
                            }
                        });
                    });
                });
            }
        }

        let mut target = cpui::Offscreen::new(1000., 700., 1.).unwrap();
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        let mut app = ScrollBench { scroll_step: 0. };
        ctx.frame(&mut target, &mut app);
        ctx.frame(&mut target, &mut app);
        let pixels_before = target.snapshot().pixels.to_vec();
        let edge_idx = (696 * 1000 + 6) as usize;
        let bg_before = pixels_before[edge_idx];

        let start = Instant::now();
        for _ in 0..24 {
            app.scroll_step += 40.;
            ctx.input.pointer = Some((500., 350.));
            ctx.input.scroll = -40.;
            ctx.frame(&mut target, &mut app);
        }
        let elapsed = start.elapsed();
        let snap_after = target.snapshot();
        assert_eq!(bg_before, snap_after.pixels[edge_idx], "滚动后底层固定背景边缘像素不应位移");
        let center_diff = pixels_before.iter().zip(&snap_after.pixels).filter(|(a, b)| a != b).count();
        assert!(center_diff > 1000, "前景滚动列表应独立移动");
        eprintln!(
            "backdrop scroll 24 frames elapsed = {:?} ({:.2} ms/frame), diff_pixels = {}",
            elapsed,
            elapsed.as_secs_f64() * 1000.0 / 24.0,
            center_diff
        );
    }

    fn backdrop_top_pixel(bitmap: &Bitmap) -> [f32; 3] {
        let idx = (20 * 960 + 480) * 4;
        let px = &bitmap.rgba()[idx..idx + 3];
        [f32::from(px[0]), f32::from(px[1]), f32::from(px[2])]
    }

    fn chroma_cosine(a: [f32; 3], b: [f32; 3]) -> f32 {
        let center = |v: [f32; 3]| {
            let mean = (v[0] + v[1] + v[2]) / 3.0;
            [v[0] - mean, v[1] - mean, v[2] - mean]
        };
        let (a, b) = (center(a), center(b));
        let dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let norm = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        dot / (norm(a) * norm(b)).max(f32::EPSILON)
    }

    #[test]
    fn pine_palette_backgrounds_follow_selected_accent_in_light_and_dark() {
        let mut dark_bgs = Vec::new();
        for id in [2usize, 3, 4, 5, 6, 7, 8] {
            for dark in [false, true] {
                let accent = accent_of(id, dark);
                let accent_rgb = [accent.r * 255., accent.g * 255., accent.b * 255.];
                let bmp = render_bitmap(id, dark, accent, false, false);
                assert_eq!(bmp.size(), (960, 640));
                let bg = backdrop_top_pixel(&bmp);
                let spread = bg[0].max(bg[1]).max(bg[2]) - bg[0].min(bg[1]).min(bg[2]);
                assert!(
                    spread >= 10.,
                    "主题 {id}(dark={dark}) 松林背景应明显带选中色，实际 RGB={bg:?}"
                );
                assert!(
                    chroma_cosine(bg, accent_rgb) >= 0.85,
                    "主题 {id}(dark={dark}) 松林背景色相应匹配选色，实际 RGB={bg:?} 选色={accent_rgb:?}"
                );

                // 底部仍是可辨识的剪纸松林层，不是单色平铺。
                let band = &bmp.rgba()[(640 - 58) * 960 * 4..];
                let jump = band
                    .chunks_exact(4)
                    .zip(band.chunks_exact(4).skip(1))
                    .map(|(a, b)| {
                        i32::from(a[0].abs_diff(b[0]))
                            .max(i32::from(a[1].abs_diff(b[1])))
                            .max(i32::from(a[2].abs_diff(b[2])))
                    })
                    .max()
                    .unwrap_or(0);
                assert!(jump >= 12, "主题 {id}(dark={dark}) 应保留剪纸层轮廓，实际跳变={jump}");
                if dark {
                    dark_bgs.push((id, bg));
                }
            }
        }
        let pink = dark_bgs.iter().find(|(id, _)| *id == 2).unwrap().1;
        let teal = dark_bgs.iter().find(|(id, _)| *id == 8).unwrap().1;
        assert!(pink[0] > pink[1], "樱花深色背景应偏暖粉，实际 RGB={pink:?}");
        assert!(teal[1] > teal[0], "薄荷深色背景应偏青绿，实际 RGB={teal:?}");
        assert_ne!(pink, teal, "不同松林配色在深色模式下应渲染出不同背景");
    }

    #[test]
    fn pine_palette_switch_updates_cached_backdrop_and_restores_on_return() {
        struct Probe {
            index: usize,
        }
        impl cpui::App for Probe {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let theme = cpui::Theme::light().with_accent(accent_of(self.index, false));
                ui.with_theme(theme, |ui| {
                    let background = ui.theme().background;
                    ui.column().fill().bg(background).children(|ui| {
                        paint(
                            ui,
                            self.index,
                            false,
                            false,
                            None,
                            Backdrop {
                                custom: None,
                                strength: 100,
                                blur: 0,
                                viewport: (320., 200.),
                            },
                        );
                    });
                });
            }
        }
        let mut target = cpui::Offscreen::new(320., 200., 1.).unwrap();
        let mut ctx = cpui::Context::new(cpui::Theme::light());
        let mut probe = Probe { index: 2 };
        let sample = |target: &cpui::Offscreen| {
            let [_, r, g, b] = target.snapshot().pixels[30 * 320 + 160].to_be_bytes();
            [r, g, b]
        };
        for _ in 0..2 { ctx.frame(&mut target, &mut probe); }
        let pink = sample(&target);
        assert!(pink[0] > pink[1], "樱花配色应渲染暖粉背景，实际 RGB={pink:?}");

        probe.index = 8;
        for _ in 0..2 { ctx.frame(&mut target, &mut probe); }
        let teal = sample(&target);
        assert!(teal[1] > teal[0], "薄荷配色应渲染青绿背景，实际 RGB={teal:?}");
        assert_ne!(pink, teal);

        probe.index = 2;
        for _ in 0..2 { ctx.frame(&mut target, &mut probe); }
        assert_eq!(sample(&target), pink, "切回原配色应命中缓存并还原同一背景");
    }

    #[test]
    fn time_mode_sky_background_still_overrides_pine_accent_tint() {
        let sky = Sky::now();
        let pink = render_bitmap_sized(2, sky.dark, accent_of(2, sky.dark), false, false, (960., 640.), Some(sky));
        let amber = render_bitmap_sized(5, sky.dark, accent_of(5, sky.dark), false, false, (960., 640.), Some(sky));
        assert_eq!(
            backdrop_top_pixel(&pink),
            backdrop_top_pixel(&amber),
            "时间模式背景应由天色决定，不被松林选色覆盖"
        );
        let plain = render_bitmap(2, sky.dark, accent_of(2, sky.dark), false, false);
        assert_ne!(backdrop_top_pixel(&pink), backdrop_top_pixel(&plain));
    }

    #[test]
    fn five_scenes_preview_dark_neutral_and_pets_distinct() {
        let distinct_ids = [0usize, 1, 3, 9, 10];
        let mut light_snaps = Vec::new();
        for &id in &distinct_ids {
            let bmp = render_bitmap(id, false, accent_of(id, false), false, false);
            assert_eq!(bmp.size(), (960, 640));
            light_snaps.push((id, bmp));

            let pv_l = preview(id, false);
            let pv_d = preview(id, true);
            assert_eq!(pv_l.size(), (280, 140));
            assert_eq!(pv_d.size(), (280, 140));
            assert_ne!(pv_l.rgba(), pv_d.rgba(), "主题 {id} 浅深预览应有明显区分");

            // 暗色大底中性偏黑检查：不能染蓝（B - R <= 10 且低亮度）；松林配色按选色着色。
            let dark_bmp = render_bitmap(id, true, accent_of(id, true), false, false);
            let px = &dark_bmp.rgba()[((120 * 960 + 480) * 4)..][..4];
            let (r, g, b) = (px[0] as i32, px[1] as i32, px[2] as i32);
            if matches!(SceneKind::from_theme(id), SceneKind::PineForest) {
                let accent = accent_of(id, true);
                let accent_rgb = [accent.r * 255., accent.g * 255., accent.b * 255.];
                assert!(
                    chroma_cosine([r as f32, g as f32, b as f32], accent_rgb) >= 0.85,
                    "主题 {id} 松林暗色大底应匹配选色，实际 RGB=({r},{g},{b})"
                );
            } else {
                assert!(r < 42 && g < 42 && b < 46, "主题 {id} 暗色大底应偏黑，实际 RGB=({r},{g},{b})");
                assert!(b - r <= 10, "主题 {id} 暗色大底不可染蓝，实际 RGB=({r},{g},{b})");
            }
        }

        // 两两场景在底部 58px 可见带内像素差异明显
        for i in 0..light_snaps.len() {
            for j in (i + 1)..light_snaps.len() {
                let (a_id, a) = &light_snaps[i];
                let (b_id, b) = &light_snaps[j];
                let band_start = (640 - 58) * 960 * 4;
                let diff = a.rgba()[band_start..]
                    .chunks_exact(4)
                    .zip(b.rgba()[band_start..].chunks_exact(4))
                    .filter(|(p, q)| p != q)
                    .count();
                assert!(diff > 5000, "主题 {a_id} 与 {b_id} 底部 58px 差异不足: {diff}");
            }
        }

        // 其余旧强调色复用松林场景
        let pine_accent = accent_of(3, false);
        assert_eq!(
            render_bitmap(3, false, pine_accent, false, false).rgba(),
            render_bitmap(4, false, pine_accent, false, false).rgba()
        );

        // 海风狗狗左下端坐白毛小狗在底部 58px 内自然偏白而非蓝色
        let dog_bmp = &light_snaps.iter().find(|(id, _)| *id == 10).unwrap().1;
        let dpx = &dog_bmp.rgba()[((618 * 960 + 82) * 4)..][..4];
        assert!(
            dpx[0] >= 220 && dpx[1] >= 215 && dpx[2] >= 210 && (dpx[2] as i32 - dpx[0] as i32).abs() <= 14,
            "海风狗狗小狗毛色应为自然白/暖白而非蓝色，实际 RGB=({},{},{})",
            dpx[0], dpx[1], dpx[2]
        );
    }

    #[test]
    fn frosted_backdrop_keeps_blurred_illustration() {
        let glass = render_bitmap(9, false, accent_of(9, false), true, false);
        assert_eq!(glass.size(), (960, 640));
        assert!(glass.rgba()[3] < 160);
        let blurred = blur_bitmap(&glass, DEFAULT_BLUR);
        assert_eq!(blurred.size(), (480, 320));
        assert!(blurred.rgba()[3] < 160);
        let band = (320 - 29) * 480 * 4;
        let lum = |px: &[u8]| i32::from(px[0]) + i32::from(px[1]) + i32::from(px[2]);
        let min = blurred.rgba()[band..].chunks_exact(4).map(lum).min().unwrap();
        let max = blurred.rgba()[band..].chunks_exact(4).map(lum).max().unwrap();
        assert!(max - min > 20, "磨砂态应保留虚化插画色块，亮度范围={min}..{max}");
    }

    #[test]
    fn blurred_backdrop_renders_one_half_res_bitmap() {
        let solid = render_blurred_sized(9, false, accent_of(9, false), false, false, (960., 640.), 4, None);
        assert_eq!(solid.size(), (480, 320));
        let glass = render_blurred_sized(9, false, accent_of(9, false), true, false, (960., 640.), 4, None);
        assert_eq!(glass.size(), (480, 320));
        assert!(glass.rgba()[3] < 160, "模糊位图应保持磨砂半透明，实际 alpha={}", glass.rgba()[3]);
    }

    fn relative_luminance(rgb: [u8; 3]) -> f32 {
        let lin = |v: u8| {
            let s = f32::from(v) / 255.;
            if s <= 0.03928 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2])
    }

    fn contrast_ratio(a: [u8; 3], b: [u8; 3]) -> f32 {
        let (la, lb) = (relative_luminance(a), relative_luminance(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }

    fn custom_wallpaper_pixel(theme: cpui::Theme, wallpaper: &Bitmap, strength: u8, is_chat: bool) -> [u8; 3] {
        struct Probe {
            wallpaper: Bitmap,
            strength: u8,
            is_chat: bool,
        }
        impl cpui::App for Probe {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let t = ui.theme();
                ui.column().fill().bg(t.background).children(|ui| {
                    paint(ui, 0, false, self.is_chat, None, Backdrop {
                        custom: Some(&self.wallpaper),
                        strength: self.strength,
                        blur: 0,
                        viewport: (32., 32.),
                    });
                });
            }
        }
        let mut target = cpui::Offscreen::new(32., 32., 1.).unwrap();
        let mut ctx = cpui::Context::new(theme);
        let mut probe = Probe { wallpaper: wallpaper.clone(), strength, is_chat };
        ctx.frame(&mut target, &mut probe);
        ctx.frame(&mut target, &mut probe);
        let [_, r, g, b] = target.snapshot().pixels[16 * 32 + 16].to_be_bytes();
        [r, g, b]
    }

    #[test]
    fn custom_wallpaper_obeys_strength_over_theme_backdrop() {
        let white = Bitmap::from_rgba(2, 2, [255u8; 16].to_vec()).unwrap();
        let center = custom_wallpaper_pixel(cpui::Theme::dark(), &white, 100, false);
        assert!(
            center[0] > 80 && center[0] < 150
                && center[1] > 80 && center[1] < 150
                && center[2] > 80 && center[2] < 150,
            "强度 100% 应保留自定义壁纸并叠加中性遮罩压暗: {center:?}"
        );
        let dim = custom_wallpaper_pixel(cpui::Theme::dark(), &white, 0, false);
        assert!(dim[0] < 100 && dim[1] < 100 && dim[2] < 100, "强度 0% 应只保留主题底色: {dim:?}");
        assert!(
            relative_luminance(center) > relative_luminance(dim) + 0.05,
            "强度 100% 仍应明显亮于强度 0 的主题底色"
        );
        let mid = custom_wallpaper_pixel(cpui::Theme::dark(), &white, 50, false);
        assert!(
            relative_luminance(mid) > relative_luminance(dim)
                && relative_luminance(mid) < relative_luminance(center),
            "壁纸强度滑杆应按比例过渡: dim={dim:?} mid={mid:?} full={center:?}"
        );
    }

    #[test]
    fn custom_wallpaper_scrim_keeps_contrast_for_bright_and_dark_backgrounds() {
        let white = Bitmap::from_rgba(2, 2, [255u8; 16].to_vec()).unwrap();
        let black = Bitmap::from_rgba(2, 2, [0, 0, 0, 255].repeat(4)).unwrap();
        // 亮壁纸 + 深色主题：普通页覆盖约 60% 深底，聊天页更深。
        let dark_normal = custom_wallpaper_pixel(cpui::Theme::dark(), &white, 100, false);
        let dark_chat = custom_wallpaper_pixel(cpui::Theme::dark(), &white, 100, true);
        let dark_base = custom_wallpaper_pixel(cpui::Theme::dark(), &white, 0, false);
        assert!(
            contrast_ratio(dark_normal, [255, 255, 255]) >= 4.5,
            "深色普通页亮壁纸与白字对比不足: {dark_normal:?}"
        );
        assert!(
            contrast_ratio(dark_chat, [255, 255, 255]) >= 7.0,
            "深色聊天页亮壁纸遮罩应更深: {dark_chat:?}"
        );
        assert!(
            relative_luminance(dark_chat) < relative_luminance(dark_normal),
            "聊天页遮罩应比普通页更深: normal={dark_normal:?} chat={dark_chat:?}"
        );
        assert!(
            relative_luminance(dark_normal) > relative_luminance(dark_base) + 0.05,
            "深色遮罩下仍应看出自定义壁纸而非退化为纯底色"
        );
        // 暗壁纸 + 浅色主题：浅色亮底遮罩压住暗部，聊天页更亮。
        let light_normal = custom_wallpaper_pixel(cpui::Theme::light(), &black, 100, false);
        let light_chat = custom_wallpaper_pixel(cpui::Theme::light(), &black, 100, true);
        let light_base = custom_wallpaper_pixel(cpui::Theme::light(), &black, 0, false);
        assert!(
            contrast_ratio(light_normal, [0x18, 0x18, 0x1b]) >= 4.5,
            "浅色普通页暗壁纸与深字对比不足: {light_normal:?}"
        );
        assert!(
            contrast_ratio(light_chat, [0x18, 0x18, 0x1b]) >= 7.0,
            "浅色聊天页暗壁纸遮罩应更亮: {light_chat:?}"
        );
        assert!(
            relative_luminance(light_chat) > relative_luminance(light_normal),
            "浅色聊天页遮罩应比普通页更亮: normal={light_normal:?} chat={light_chat:?}"
        );
        assert!(
            relative_luminance(light_base) > relative_luminance(light_normal) + 0.05,
            "浅色遮罩下仍应看出暗色自定义壁纸"
        );
        let light_white = custom_wallpaper_pixel(cpui::Theme::light(), &white, 100, false);
        assert!(
            light_white[0] >= 245 && light_white[1] >= 245 && light_white[2] >= 245,
            "浅色主题用亮底遮罩，不应把亮壁纸压暗: {light_white:?}"
        );
        // 透明壁纸只显示主题底色，不被遮罩涂黑或涂白。
        let transparent = Bitmap::from_rgba(2, 2, vec![0u8; 16]).unwrap();
        let dark_clear = custom_wallpaper_pixel(cpui::Theme::dark(), &transparent, 100, false);
        let light_clear = custom_wallpaper_pixel(cpui::Theme::light(), &transparent, 100, false);
        assert!(
            dark_clear.iter().zip(&dark_base).all(|(a, b)| a.abs_diff(*b) <= 1),
            "透明壁纸应保持深色主题底色: clear={dark_clear:?} base={dark_base:?}"
        );
        assert!(
            light_clear.iter().zip(&light_base).all(|(a, b)| a.abs_diff(*b) <= 1),
            "透明壁纸应保持浅色主题底色: clear={light_clear:?} base={light_base:?}"
        );
    }
}
