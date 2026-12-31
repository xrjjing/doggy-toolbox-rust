use cpui::{Color, FillRule, LineCap, LineJoin, Path, StrokeStyle};

/// 暖杏猫猫毛色：自然橘白与暖米白，暗色压低亮度贴合中性偏黑底色。
struct CatCoat {
    orange: Color,
    deep: Color,
    cream: Color,
    ear: Color,
    ink: Color,
    shadow: Color,
}

impl CatCoat {
    fn resolve(dark: bool) -> Self {
        if dark {
            Self {
                orange: Color::hex(0xb87644).alpha(0.76),
                deep: Color::hex(0x8c552e).alpha(0.74),
                cream: Color::hex(0xd6c3ae).alpha(0.76),
                ear: Color::hex(0x9d6858).alpha(0.58),
                ink: Color::hex(0x523624).alpha(0.55),
                shadow: Color::hex(0x0b0908).alpha(0.46),
            }
        } else {
            Self {
                orange: Color::hex(0xdc935b).alpha(0.84),
                deep: Color::hex(0xbe723c).alpha(0.82),
                cream: Color::hex(0xfaf2e8).alpha(0.92),
                ear: Color::hex(0xdeb09a).alpha(0.68),
                ink: Color::hex(0x8e5e3d).alpha(0.42),
                shadow: Color::hex(0x9a7558).alpha(0.20),
            }
        }
    }
}

/// 海风狗狗毛色：自然白毛配浅暖奶影与焦糖耳背，不带蓝色偏色。
struct DogCoat {
    white: Color,
    shade: Color,
    ear: Color,
    nose: Color,
    collar: Color,
    shadow: Color,
}

impl DogCoat {
    fn resolve(dark: bool) -> Self {
        if dark {
            Self {
                white: Color::hex(0xd2cbc2).alpha(0.76),
                shade: Color::hex(0xa89f94).alpha(0.74),
                ear: Color::hex(0x988879).alpha(0.76),
                nose: Color::hex(0x3a3531).alpha(0.78),
                collar: Color::hex(0xb46d4c).alpha(0.72),
                shadow: Color::hex(0x0a0a0c).alpha(0.46),
            }
        } else {
            Self {
                white: Color::hex(0xfbf9f5).alpha(0.94),
                shade: Color::hex(0xe2d8cc).alpha(0.88),
                ear: Color::hex(0xcab69f).alpha(0.84),
                nose: Color::hex(0x4b4039).alpha(0.72),
                collar: Color::hex(0xc97b59).alpha(0.78),
                shadow: Color::hex(0x6e8596).alpha(0.22),
            }
        }
    }
}

// 身体弹起时投影留在脚下，打盹时只压低头部和橘子。
fn capybara(p: &mut cpui::Painter<'_>, sleeping: bool, happy: bool, lift: f32) {
    let ink = Color::hex(0x262b44);
    let y = -lift;
    let h = y + if sleeping { 7. } else { 0. };
    let white = Color::hex(0xffffff);
    let fur = Color::hex(0xffd16e);
    let orange = Color::hex(0xff903e);
    ellipse(p, 37., 94., 24. - lift, 2.6, Color::hex(0x502716).alpha(0.18));
    for x in [26., 48.] {
        ellipse(p, x, y + 89., 7.6, 6., Color::hex(0xffb95b));
    }
    ellipse(p, 37., y + 64., 22., 23., fur);
    let mut shorts = Path::new();
    shorts.move_to(15., y + 71.).cubic_to(26., y + 72.5, 48., y + 72.5, 59., y + 71.)
        .cubic_to(61., y + 84., 56., y + 89., 45., y + 88.)
        .cubic_to(38., y + 88., 41., y + 85., 37., y + 85.)
        .cubic_to(33., y + 85., 36., y + 88., 29., y + 88.)
        .cubic_to(18., y + 89., 13., y + 84., 15., y + 71.).close();
    p.fill_path(&shorts, FillRule::NonZero, Color::hex(0xed792e));
    for dir in [-1., 1.] {
        let x = |d: f32| 37. + dir * d;
        let mut arm = Path::new();
        arm.move_to(x(17.), y + 50.).cubic_to(x(26.), y + 53., x(31.), y + 66., x(29.), y + 76.)
            .cubic_to(x(28.), y + 81., x(21.), y + 81., x(21.), y + 76.)
            .cubic_to(x(22.), y + 66., x(19.), y + 62., x(16.), y + 59.).close();
        p.fill_path(&arm, FillRule::NonZero, Color::hex(0xffbf59));
    }

    // 包带从肩膀下方穿过，包身盖在手臂和裤腰前面。
    let mut strap = Path::new();
    strap.move_to(57., y + 51.).cubic_to(48., y + 57., 31., y + 65., 16., y + 71.);
    p.stroke_path(&strap, round_stroke(4.1), Color::hex(0xc98239));
    p.stroke_path(&strap, round_stroke(2.8), Color::hex(0xffeea4));
    let bag = y + 73.;
    ellipse(p, 16., bag + 0.7, 9.5, 7.9, Color::hex(0xc98239));
    ellipse(p, 16., bag, 9., 7.4, Color::hex(0xffec8f));
    ellipse(p, 16., bag + 3.1, 7.8, 4.6, Color::hex(0xfff6d7));
    for x in [12., 20.] { ellipse(p, x, bag - 1.4, 1., 1.3, ink); }
    ellipse(p, 16., bag + 0.5, 2.2, 1.2, Color::hex(0xed7730));

    for x in [17., 57.] {
        ellipse(p, x, h + 19., 4.5, 5.4, fur);
        ellipse(p, x, h + 19., 2.6, 3.4, Color::hex(0xffb046));
    }
    let mut head = Path::new();
    head.move_to(37., h + 12.).cubic_to(17., h + 12., 7., h + 30., 7., h + 40.)
        .cubic_to(7., h + 51., 23., h + 57., 37., h + 57.)
        .cubic_to(51., h + 57., 67., h + 51., 67., h + 40.)
        .cubic_to(67., h + 30., 57., h + 12., 37., h + 12.).close();
    p.fill_path(&head, FillRule::NonZero, fur);
    for x in [25., 49.] {
        if happy || sleeping {
            let mut eye = Path::new();
            let bend = h + if sleeping { 28. } else { 21. };
            eye.move_to(x - 3.7, h + 25.).cubic_to(x - 2., bend, x + 2., bend, x + 3.7, h + 25.);
            p.stroke_path(&eye, round_stroke(1.9), ink);
        } else {
            ellipse(p, x, h + 24.5, 4.8, 4.6, white);
            let pupil = if x < 37. { x + 0.7 } else { x - 0.7 };
            ellipse(p, pupil, h + 25., 3.7, 4., ink);
            ellipse(p, pupil + 1., h + 23.2, 1.1, 1., white);
        }
    }
    ellipse(p, 37., h + 42., 28., 15.4, orange);
    if happy || sleeping {
        let mut lip = Path::new();
        let bend = h + if happy { 49. } else { 46. };
        lip.move_to(34., h + 45.).cubic_to(35., bend, 39., bend, 40., h + 45.);
        p.stroke_path(&lip, round_stroke(1.5), Color::hex(0x8e4124));
    } else {
        ellipse(p, 37., h + 45., 2.9, 2.5, ink);
        ellipse(p, 37., h + 43., 1.9, 0.7, white);
    }
    ellipse(p, 37., h + 6.7, 1., 1.6, Color::hex(0x836641));
    ellipse(p, 37., h + 10.5, 7.7, 4.8, orange);
    ellipse(p, 34., h + 8.8, 1.7, 0.8, Color::hex(0xffcd78));
}

fn expression(p: &mut cpui::Painter<'_>, sleeping: bool, happy: bool) {
    if happy {
        let mut heart = Path::new();
        heart.move_to(65., 14.).cubic_to(57., 7., 53., 17., 65., 23.)
            .cubic_to(77., 13., 69., 7., 65., 14.).close();
        p.fill_path(&heart, FillRule::NonZero, Color::hex(0xff7886));
    } else if sleeping {
        let mut z = Path::new();
        for (x, y, w) in [(53., 15., 5.), (62., 5., 7.)] {
            z.move_to(x, y).line_to(x + w, y).line_to(x, y + w).line_to(x + w, y + w);
        }
        p.stroke_path(&z, round_stroke(2.), Color::hex(0x9689cd));
    }
}

#[derive(Clone, Copy)]
struct Drag {
    start: (f32, f32),
    moved: bool,
}

/// 位置按窗口可活动区域的比例保存，拖动只预览，松手才更新偏好。
pub(in crate::desktop) fn companion(
    ui: &mut cpui::Ui<'_>, rail: f32, busy: bool, position: &mut Option<(f32, f32)>, image: Option<&cpui::Bitmap>,
) {
    use cpui::{CursorIcon, Key, accesskit::Role};
    const W: f32 = 74.;
    const H: f32 = 98.;
    use std::time::Duration;
    let t = ui.theme();
    let now = ui.elapsed();
    let (width, height) = ui.window_size();
    let top = ui.title_bar_insets().height.max(4.);
    let (dx, dy) = ((width - W - 8.).max(1.), (height - H - top - 4.).max(1.));
    // 矮窗口避开工作区菜单，停在公共入口文字右侧。
    let home = if rail < 120. { (4., height - 214.) }
        else if height < 780. { (rail - W - 12., height - 174.) }
        else { ((rail - W) / 2., height - 310.) };
    let (mut x, mut y) = position.map_or(home, |(u, v)| (4. + u * dx, top + v * dy));
    let mut drag = ui.local("drag", || None::<Drag>);
    if let (Some(d), Some((px, py))) = (&mut drag, ui.pointer()) {
        let (mx, my) = (px - d.start.0, py - d.start.1);
        // 与 CPUI 的点击容差一致，拖回起点也不再触发单击。
        d.moved |= mx.abs().max(my.abs()) > 4.;
        if d.moved { x += mx; y += my; }
    }
    x = x.clamp(4., 4. + dx);
    y = y.clamp(top, top + dy);
    let active = ui.input().pressed || !ui.input().keys.is_empty() || !ui.input().text.is_empty() || busy || drag.is_some();
    let idle = ui.local_mut("pet-active", || now, |last| {
        if active { *last = now; }
        now.saturating_sub(*last)
    });
    let sleep = Duration::from_secs(35);
    let greeting = Duration::from_millis(2400);
    let since = ui.local("pet-tap", || None::<Duration>).map(|last| now.saturating_sub(last)).unwrap_or(Duration::MAX);
    let jump = if t.motion > 0. && since < Duration::from_millis(620) {
        ui.request_repaint_after(Duration::from_millis(40));
        (since.as_secs_f32() * std::f32::consts::PI / 0.62).sin() * 5.
    } else { 0. };
    let happy = since < greeting && !drag.is_some_and(|d| d.moved);
    let pose = if happy {
        ui.request_repaint_after(greeting - since);
        "打招呼"
    } else if idle >= sleep {
        "休息"
    } else {
        ui.request_repaint_after(sleep - idle);
        "陪伴"
    };
    let response = ui.column().absolute().left(x).top(y).w(W).h(H).children(|ui| {
        // 图片只负责显示，透明画布统一接收点击和拖动，跳跃时命中区域不变。
        if let Some(bitmap) = image {
            let (w, h) = bitmap.size();
            let scale = (W / w as f32).min((H - 6.) / h as f32);
            let (w, h) = (w as f32 * scale, h as f32 * scale);
            ui.column().absolute().left((W - w) / 2.).top((H - h) / 2. + 3. - jump)
                .w(w).h(h).children(|ui| { ui.image(bitmap).size(w, h); });
        }
        let label = if image.is_some() { "摸摸桌宠" } else { "摸摸水豚" };
        ui.canvas(W, H).aria_role(Role::Button).aria_label(label)
            .aria_description(pose).focusable().keys(&[Key::Enter, Key::Space]).paint(|p| {
                if image.is_none() { capybara(p, idle >= sleep, happy, jump); }
                expression(p, idle >= sleep, happy);
            })
    });
    if happy {
        let left = if x + W + 100. < width { x + W } else { x - 88. };
        ui.column().absolute().left(left).top(y + 14.).rounded(12).px(8).py(5).bg(t.surface).children(|ui| {
            ui.text(if image.is_some() { "你好呀！" } else { "橘子给你！" }).text_size(12).text_color(t.foreground);
        });
    }
    if response.pressed() {
        ui.set_cursor(CursorIcon::Grabbing);
        if ui.input().pressed { drag = ui.pointer().map(|start| Drag { start, moved: false }); }
    } else if response.hovered() { ui.set_cursor(CursorIcon::Grab); }
    let moved = drag.is_some_and(|d| d.moved);
    if response.released() && moved && !ui.input().cancel {
        *position = Some(((x - 4.) / dx, (y - top) / dy));
    } else if !moved && response.double_clicked() {
        *position = None;
        ui.local_mut("pet-tap", || None::<Duration>, |last| *last = None);
        ui.request_repaint();
    } else if (!moved && response.clicked()) || ui.key_pressed_on(&response, Key::Enter) || ui.key_pressed_on(&response, Key::Space) {
        ui.local_mut("pet-tap", || None::<Duration>, |last| *last = Some(now));
        ui.local_mut("pet-active", || now, |last| *last = now);
        ui.request_repaint();
    }
    if !response.pressed() { drag = None; }
    ui.local_mut("drag", || None::<Drag>, |state| *state = drag);
}

#[test]
fn pet_drag_tracks_pointer_then_saves_and_scales_inside_window() {
    use crate::desktop::{Desktop, Preferences, Window, store};
    use cpui::{Context, Offscreen};
    let db = rusqlite::Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    let mut app = Desktop::load(&db, ":memory:".into()).unwrap();
    // 宠物拖拽用例针对工具首页，启动默认页改为对话页后需显式指定。
    app.page = "home".into();
    let mut ctx = Context::new(app.themes().0);
    let mut window = Window::new(db, app);
    let mut screen = Offscreen::new(1220., 810., 1.).unwrap();
    let pet = |ctx: &Context| ctx.accessibility().nodes.iter()
        .find(|(_, n)| n.label() == Some("摸摸水豚")).unwrap().1.bounds().unwrap();
    let saved = |window: &Window| store::get::<Preferences>(&window.db, "desktop").unwrap().pet_position;
    ctx.frame(&mut screen, &mut window);
    let initial = pet(&ctx);
    ctx.input.pointer = Some((initial.x0 as f32 + 24., initial.y0 as f32 + 35.));
    ctx.input.down = true;
    ctx.input.pressed = true;
    ctx.frame(&mut screen, &mut window);
    ctx.input.pointer = Some((574., 335.));
    ctx.frame(&mut screen, &mut window);
    assert_eq!((pet(&ctx).x0, pet(&ctx).y0), (550., 300.));
    assert_eq!(saved(&window), None);
    ctx.input.pointer = Some((1219., 809.));
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut screen, &mut window);
    assert_eq!(saved(&window), Some((1., 1.)));
    assert_eq!(window.app.page, "home");
    window.app = Desktop::load(&window.db, ":memory:".into()).unwrap();
    window.app.folded_nav = true;
    let mut small = Offscreen::new(842., 550., 1.).unwrap();
    ctx.frame(&mut small, &mut window);
    assert_eq!((pet(&ctx).x1, pet(&ctx).y1), (838., 546.));
    assert!(!ctx.accessibility().nodes.iter().any(|(_, n)| n.label() == Some("橘子给你！")));
}

/// 4 段三次贝塞尔近似椭圆，用于头部、身躯、爪子与投影。
fn ellipse(p: &mut cpui::Painter<'_>, cx: f32, cy: f32, rx: f32, ry: f32, color: Color) {
    let (kx, ky) = (rx * 0.5522848, ry * 0.5522848);
    let mut path = Path::new();
    path.move_to(cx, cy - ry)
        .cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy)
        .cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry)
        .cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy)
        .cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry)
        .close();
    p.fill_path(&path, FillRule::NonZero, color);
}

fn round_stroke(width: f32) -> StrokeStyle<'static> {
    StrokeStyle::new(width).cap(LineCap::Round).join(LineJoin::Round)
}

/// 暖杏猫猫前景：4 只不同姿态（端坐、伸懒腰、趴睡、漫步）的自然橘白猫与长尾。
/// 主画布 960x640 下整体收敛在底部 58px 内，靠边分布以避开居中内容卡片。
pub(super) fn draw_cats(p: &mut cpui::Painter<'_>, w: f32, h: f32, u: f32, dark: bool, is_chat: bool) {
    let c = CatCoat::resolve(dark);
    let s = (if is_chat { 0.80 } else { 1.0 }) * u;
    cat_sitting(p, w * 0.088, h - 8. * u, 0.86 * s, 1.0, &c);
    cat_stretching(p, w * 0.235, h - 7. * u, 0.90 * s, 1.0, &c);
    cat_loaf(p, w * 0.685, h - 7. * u, 0.96 * s, &c);
    cat_walking(p, w * 0.902, h - 8. * u, 0.90 * s, -1.0, &c);
}

/// 端坐橘白猫（dir = 1.0 朝右，-1.0 朝左；x, y 为脚底中心）。
fn cat_sitting(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, dir: f32, c: &CatCoat) {
    let px = |dx: f32| x + dx * s * dir;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(0.), py(1.5), 22. * s, 4.5 * s, c.shadow);

    // 上翘长尾与白尾尖
    let mut tail = Path::new();
    tail.move_to(px(-11.), py(-6.))
        .cubic_to(px(-30.), py(-4.), px(-34.), py(-26.), px(-24.), py(-39.))
        .cubic_to(px(-20.), py(-44.), px(-15.), py(-41.), px(-18.), py(-35.));
    p.stroke_path(&tail, round_stroke(5.6 * s), c.deep);
    let mut tip = Path::new();
    tip.move_to(px(-25.), py(-37.))
        .cubic_to(px(-22.), py(-43.), px(-16.), py(-42.), px(-18.), py(-35.));
    p.stroke_path(&tip, round_stroke(5.2 * s), c.cream);

    // 橘背 + 白胸腹 + 白前爪
    let mut body = Path::new();
    body.move_to(px(-15.), py(0.))
        .cubic_to(px(-18.), py(-18.), px(-12.), py(-35.), px(0.), py(-36.))
        .cubic_to(px(12.), py(-36.), px(16.), py(-19.), px(13.), py(0.))
        .close();
    p.fill_path(&body, FillRule::NonZero, c.orange);

    let mut chest = Path::new();
    chest.move_to(px(-3.), py(-2.))
        .cubic_to(px(-5.), py(-17.), px(0.), py(-30.), px(6.), py(-30.))
        .cubic_to(px(13.), py(-26.), px(14.), py(-12.), px(11.), py(0.))
        .close();
    p.fill_path(&chest, FillRule::NonZero, c.cream);
    ellipse(p, px(6.), py(-1.5), 5.2 * s, 2.8 * s, c.cream);
    ellipse(p, px(11.), py(-1.2), 4.5 * s, 2.6 * s, c.cream);

    // 尖耳与开脸猫头
    let (hx, hy) = (px(3.), py(-42.));
    let mut ear_l = Path::new();
    ear_l.move_to(hx - 10. * s * dir, hy - 3. * s)
        .line_to(hx - 11. * s * dir, hy - 18. * s)
        .line_to(hx - 1. * s * dir, hy - 10. * s)
        .close();
    p.fill_path(&ear_l, FillRule::NonZero, c.deep);

    let mut ear_r = Path::new();
    ear_r.move_to(hx + 2. * s * dir, hy - 10. * s)
        .line_to(hx + 11. * s * dir, hy - 17.5 * s)
        .line_to(hx + 11. * s * dir, hy - 2.5 * s)
        .close();
    p.fill_path(&ear_r, FillRule::NonZero, c.orange);

    let mut ear_in = Path::new();
    ear_in.move_to(hx + 4.5 * s * dir, hy - 9. * s)
        .line_to(hx + 9.2 * s * dir, hy - 14.2 * s)
        .line_to(hx + 9.2 * s * dir, hy - 5.2 * s)
        .close();
    p.fill_path(&ear_in, FillRule::NonZero, c.ear);

    ellipse(p, hx, hy, 12.2 * s, 10.4 * s, c.orange);
    let mut muzzle = Path::new();
    muzzle.move_to(hx - 4. * s * dir, hy + 8.5 * s)
        .cubic_to(hx - 2. * s * dir, hy + 0.5 * s, hx + 5. * s * dir, hy - 1.5 * s, hx + 11.8 * s * dir, hy + 2. * s)
        .cubic_to(hx + 11. * s * dir, hy + 9.5 * s, hx + 2. * s * dir, hy + 11. * s, hx - 4. * s * dir, hy + 8.5 * s)
        .close();
    p.fill_path(&muzzle, FillRule::NonZero, c.cream);

    // 虎斑纹与微笑闭眼
    let mut stripe = Path::new();
    stripe.move_to(px(-12.5), py(-22.)).quad_to(px(-7.), py(-23.), px(-5.), py(-18.));
    p.stroke_path(&stripe, round_stroke(2.2 * s), c.deep);
    let mut eye = Path::new();
    eye.move_to(hx + 4.5 * s * dir, hy - 0.5 * s)
        .quad_to(hx + 6.5 * s * dir, hy - 2.4 * s, hx + 8.5 * s * dir, hy - 0.4 * s);
    p.stroke_path(&eye, round_stroke(1.35 * s), c.ink);
}

/// 伸懒腰橘白猫：低伏前伸、抬臀翘尾。
fn cat_stretching(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, dir: f32, c: &CatCoat) {
    let px = |dx: f32| x + dx * s * dir;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(2.), py(1.5), 32. * s, 4.2 * s, c.shadow);

    let mut tail = Path::new();
    tail.move_to(px(-20.), py(-20.))
        .cubic_to(px(-30.), py(-33.), px(-24.), py(-47.), px(-15.), py(-46.))
        .cubic_to(px(-10.), py(-45.5), px(-11.), py(-40.), px(-15.), py(-40.));
    p.stroke_path(&tail, round_stroke(4.8 * s), c.deep);

    let mut body = Path::new();
    body.move_to(px(-21.), py(0.))
        .line_to(px(-23.), py(-16.))
        .cubic_to(px(-22.), py(-27.), px(-11.), py(-27.), px(-4.), py(-19.))
        .cubic_to(px(5.), py(-10.), px(14.), py(-9.), px(21.), py(-8.))
        .cubic_to(px(26.), py(-6.), px(28.), py(-1.), px(25.), py(0.))
        .line_to(px(6.), py(0.))
        .cubic_to(px(-2.), py(-7.), px(-9.), py(-8.), px(-14.), py(0.))
        .close();
    p.fill_path(&body, FillRule::NonZero, c.orange);

    let mut belly = Path::new();
    belly.move_to(px(-12.), py(-6.))
        .cubic_to(px(-2.), py(-9.), px(9.), py(-7.), px(26.), py(-3.))
        .line_to(px(25.), py(0.5))
        .line_to(px(6.), py(0.5))
        .cubic_to(px(-1.), py(-4.), px(-8.), py(-5.), px(-12.), py(-6.))
        .close();
    p.fill_path(&belly, FillRule::NonZero, c.cream);

    let mut paw = Path::new();
    paw.move_to(px(16.), py(-2.)).line_to(px(33.), py(-1.2));
    p.stroke_path(&paw, round_stroke(4.2 * s), c.cream);

    let (hx, hy) = (px(18.), py(-12.));
    let mut ear = Path::new();
    ear.move_to(hx - 4. * s * dir, hy - 5. * s)
        .line_to(hx - 1. * s * dir, hy - 14. * s)
        .line_to(hx + 4. * s * dir, hy - 6. * s)
        .close();
    p.fill_path(&ear, FillRule::NonZero, c.deep);
    ellipse(p, hx, hy, 9.2 * s, 7.6 * s, c.orange);
    ellipse(p, hx + 3.2 * s * dir, hy + 2.2 * s, 5.5 * s, 4.2 * s, c.cream);
}

/// 趴睡蜷团橘白猫：低矮圆润，贴底边展现。
fn cat_loaf(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, c: &CatCoat) {
    let px = |dx: f32| x + dx * s;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(0.), py(1.5), 29. * s, 4.5 * s, c.shadow);

    let mut tail = Path::new();
    tail.move_to(px(19.), py(-3.))
        .cubic_to(px(34.), py(-1.), px(42.), py(-7.), px(46.), py(-13.));
    p.stroke_path(&tail, round_stroke(4.8 * s), c.deep);

    let mut loaf = Path::new();
    loaf.move_to(px(-23.), py(0.))
        .cubic_to(px(-24.), py(-17.), px(-10.), py(-25.), px(4.), py(-24.))
        .cubic_to(px(18.), py(-23.), px(25.), py(-12.), px(23.), py(0.))
        .close();
    p.fill_path(&loaf, FillRule::NonZero, c.cream);

    let mut cape = Path::new();
    cape.move_to(px(-14.), py(-10.))
        .cubic_to(px(-10.), py(-23.), px(4.), py(-25.), px(16.), py(-20.))
        .cubic_to(px(23.), py(-15.), px(24.), py(-6.), px(22.), py(-2.))
        .cubic_to(px(10.), py(-5.), px(-4.), py(-6.), px(-14.), py(-10.))
        .close();
    p.fill_path(&cape, FillRule::NonZero, c.orange);

    let (hx, hy) = (px(-17.), py(-13.5));
    let mut ear_l = Path::new();
    ear_l.move_to(hx - 7. * s, hy - 4. * s)
        .line_to(hx - 6. * s, hy - 14.5 * s)
        .line_to(hx + 1. * s, hy - 8. * s)
        .close();
    p.fill_path(&ear_l, FillRule::NonZero, c.orange);
    let mut ear_r = Path::new();
    ear_r.move_to(hx + 1. * s, hy - 8. * s)
        .line_to(hx + 8. * s, hy - 14. * s)
        .line_to(hx + 8. * s, hy - 3. * s)
        .close();
    p.fill_path(&ear_r, FillRule::NonZero, c.deep);

    ellipse(p, hx, hy, 10.5 * s, 8.8 * s, c.cream);
    let mut cap = Path::new();
    cap.move_to(hx - 9. * s, hy - 3. * s)
        .cubic_to(hx - 6. * s, hy - 10. * s, hx + 6. * s, hy - 10. * s, hx + 9.5 * s, hy - 2. * s)
        .quad_to(hx, hy - 2.5 * s, hx - 9. * s, hy - 3. * s)
        .close();
    p.fill_path(&cap, FillRule::NonZero, c.orange);

    let mut eye = Path::new();
    eye.move_to(hx - 6. * s, hy + 0.5 * s)
        .quad_to(hx - 3.5 * s, hy + 2.6 * s, hx - 1. * s, hy + 0.5 * s);
    p.stroke_path(&eye, round_stroke(1.3 * s), c.ink);
}

/// 漫步橘白猫：迈步姿态与 S 形高翘长尾。
fn cat_walking(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, dir: f32, c: &CatCoat) {
    let px = |dx: f32| x + dx * s * dir;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(0.), py(1.5), 26. * s, 4.2 * s, c.shadow);

    let mut tail = Path::new();
    tail.move_to(px(-17.), py(-22.))
        .cubic_to(px(-29.), py(-27.), px(-32.), py(-43.), px(-24.), py(-52.))
        .cubic_to(px(-19.), py(-56.), px(-15.), py(-52.), px(-18.), py(-47.));
    p.stroke_path(&tail, round_stroke(4.9 * s), c.deep);

    let mut legs_back = Path::new();
    legs_back.move_to(px(-12.), py(-13.)).line_to(px(-16.), py(-1.));
    legs_back.move_to(px(10.), py(-13.)).line_to(px(6.), py(-1.));
    p.stroke_path(&legs_back, round_stroke(4.4 * s), c.deep);

    let mut torso = Path::new();
    torso.move_to(px(-19.), py(-16.))
        .cubic_to(px(-18.), py(-27.), px(-4.), py(-28.), px(14.), py(-26.))
        .cubic_to(px(21.), py(-25.), px(22.), py(-14.), px(15.), py(-11.))
        .cubic_to(px(4.), py(-9.), px(-10.), py(-9.), px(-19.), py(-16.))
        .close();
    p.fill_path(&torso, FillRule::NonZero, c.orange);

    ellipse(p, px(1.), py(-13.), 14. * s, 5.2 * s, c.cream);
    let mut legs_front = Path::new();
    legs_front.move_to(px(-8.), py(-13.)).line_to(px(-6.), py(-1.));
    legs_front.move_to(px(14.), py(-13.)).line_to(px(18.), py(-1.));
    p.stroke_path(&legs_front, round_stroke(4.6 * s), c.cream);

    let (hx, hy) = (px(20.), py(-31.));
    let mut ear = Path::new();
    ear.move_to(hx - 5. * s * dir, hy - 5. * s)
        .line_to(hx - 4. * s * dir, hy - 16. * s)
        .line_to(hx + 3. * s * dir, hy - 7. * s)
        .close();
    p.fill_path(&ear, FillRule::NonZero, c.orange);
    let mut ear2 = Path::new();
    ear2.move_to(hx + 1. * s * dir, hy - 7. * s)
        .line_to(hx + 7. * s * dir, hy - 15. * s)
        .line_to(hx + 8. * s * dir, hy - 4. * s)
        .close();
    p.fill_path(&ear2, FillRule::NonZero, c.deep);

    ellipse(p, hx, hy, 10.2 * s, 8.8 * s, c.orange);
    ellipse(p, hx + 4. * s * dir, hy + 2.5 * s, 5.8 * s, 4.5 * s, c.cream);
    let mut eye = Path::new();
    eye.move_to(hx + 3. * s * dir, hy - 1. * s)
        .quad_to(hx + 5. * s * dir, hy - 2.6 * s, hx + 7. * s * dir, hy - 0.8 * s);
    p.stroke_path(&eye, round_stroke(1.3 * s), c.ink);
}

/// 海风狗狗前景：4 只不同姿态（端坐、小跑、趴歇、回望）的自然白毛小狗，整体收敛在底部 58px 内。
pub(super) fn draw_dogs(p: &mut cpui::Painter<'_>, w: f32, h: f32, u: f32, dark: bool, is_chat: bool) {
    let c = DogCoat::resolve(dark);
    let s = (if is_chat { 0.80 } else { 1.0 }) * u;
    dog_sitting(p, w * 0.084, h - 8. * u, 0.88 * s, 1.0, &c);
    dog_trotting(p, w * 0.236, h - 7. * u, 0.94 * s, 1.0, &c);
    dog_resting(p, w * 0.722, h - 7. * u, 0.98 * s, &c);
    dog_sitting(p, w * 0.910, h - 8. * u, 0.85 * s, -1.0, &c);
}

/// 端坐白毛小狗：蓬松剪纸轮廓、垂耳、暖色项圈与卷尾。
fn dog_sitting(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, dir: f32, c: &DogCoat) {
    let px = |dx: f32| x + dx * s * dir;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(0.), py(1.5), 23. * s, 4.5 * s, c.shadow);

    let mut tail = Path::new();
    tail.move_to(px(-12.), py(-9.))
        .cubic_to(px(-27.), py(-12.), px(-28.), py(-29.), px(-17.), py(-31.));
    p.stroke_path(&tail, round_stroke(7.4 * s), c.shade);
    p.stroke_path(&tail, round_stroke(5.2 * s), c.white);

    let mut body_shade = Path::new();
    body_shade.move_to(px(-16.), py(0.))
        .cubic_to(px(-19.), py(-17.), px(-12.), py(-33.), px(0.), py(-34.))
        .cubic_to(px(12.), py(-34.), px(16.), py(-18.), px(13.), py(0.))
        .close();
    p.fill_path(&body_shade, FillRule::NonZero, c.shade);

    let mut body = Path::new();
    body.move_to(px(-11.), py(0.))
        .cubic_to(px(-13.), py(-16.), px(-7.), py(-32.), px(2.), py(-33.))
        .cubic_to(px(13.), py(-32.), px(16.), py(-16.), px(13.), py(0.))
        .close();
    p.fill_path(&body, FillRule::NonZero, c.white);

    ellipse(p, px(7.), py(-20.), 7.5 * s, 9. * s, c.white);
    ellipse(p, px(6.5), py(-1.6), 5.5 * s, 3.0 * s, c.white);
    ellipse(p, px(12.2), py(-1.4), 4.6 * s, 2.8 * s, c.shade);

    let mut collar = Path::new();
    collar.move_to(px(-4.), py(-31.)).quad_to(px(4.), py(-27.5), px(12.), py(-31.));
    p.stroke_path(&collar, round_stroke(2.8 * s), c.collar);

    let (hx, hy) = (px(4.), py(-40.5));
    ellipse(p, hx + 8.5 * s * dir, hy - 3. * s, 4.2 * s, 7.2 * s, c.ear);
    ellipse(p, hx, hy, 11.8 * s, 10.6 * s, c.white);
    ellipse(p, hx + 10.5 * s * dir, hy + 2.2 * s, 5.8 * s, 4.4 * s, c.white);

    let mut ear = Path::new();
    ear.move_to(hx - 7.5 * s * dir, hy - 7. * s)
        .cubic_to(hx - 14. * s * dir, hy - 2. * s, hx - 13.5 * s * dir, hy + 8.5 * s, hx - 6. * s * dir, hy + 9. * s)
        .cubic_to(hx - 1.5 * s * dir, hy + 8. * s, hx - 2. * s * dir, hy - 2. * s, hx - 7.5 * s * dir, hy - 7. * s)
        .close();
    p.fill_path(&ear, FillRule::NonZero, c.ear);

    ellipse(p, hx + 15.2 * s * dir, hy + 0.6 * s, 2.3 * s, 1.8 * s, c.nose);
    ellipse(p, hx + 5.8 * s * dir, hy - 2.2 * s, 1.55 * s, 1.65 * s, c.nose);
}

/// 欢快小跑的白毛小狗。
fn dog_trotting(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, dir: f32, c: &DogCoat) {
    let px = |dx: f32| x + dx * s * dir;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(0.), py(1.5), 25. * s, 4.0 * s, c.shadow);

    let mut tail = Path::new();
    tail.move_to(px(-16.), py(-20.))
        .cubic_to(px(-26.), py(-23.), px(-27.), py(-36.), px(-17.), py(-35.));
    p.stroke_path(&tail, round_stroke(6.2 * s), c.white);

    let mut legs_back = Path::new();
    legs_back.move_to(px(-11.), py(-12.)).line_to(px(-17.), py(-2.));
    legs_back.move_to(px(10.), py(-12.)).line_to(px(6.), py(-1.));
    p.stroke_path(&legs_back, round_stroke(4.8 * s), c.shade);

    ellipse(p, px(-1.), py(-18.), 18. * s, 9.5 * s, c.shade);
    ellipse(p, px(1.), py(-19.), 17. * s, 8.8 * s, c.white);

    let mut legs_front = Path::new();
    legs_front.move_to(px(-7.), py(-12.)).line_to(px(-5.), py(-1.));
    legs_front.move_to(px(13.), py(-12.)).line_to(px(19.), py(-2.5));
    p.stroke_path(&legs_front, round_stroke(5.0 * s), c.white);

    let (hx, hy) = (px(18.), py(-27.5));
    ellipse(p, hx, hy, 9.8 * s, 8.6 * s, c.white);
    ellipse(p, hx + 8.5 * s * dir, hy + 1.8 * s, 5.2 * s, 3.8 * s, c.white);

    let mut ear = Path::new();
    ear.move_to(hx - 4. * s * dir, hy - 6. * s)
        .cubic_to(hx - 13. * s * dir, hy - 4. * s, hx - 14. * s * dir, hy + 4. * s, hx - 6. * s * dir, hy + 5. * s)
        .close();
    p.fill_path(&ear, FillRule::NonZero, c.ear);

    let mut collar = Path::new();
    collar.move_to(px(11.), py(-21.)).line_to(px(18.), py(-18.));
    p.stroke_path(&collar, round_stroke(2.4 * s), c.collar);
    ellipse(p, hx + 12.6 * s * dir, hy + 0.5 * s, 2.0 * s, 1.6 * s, c.nose);
    ellipse(p, hx + 4.8 * s * dir, hy - 1.8 * s, 1.4 * s, 1.5 * s, c.nose);
}

/// 沙滩趴卧的白毛小狗。
fn dog_resting(p: &mut cpui::Painter<'_>, x: f32, y: f32, s: f32, c: &DogCoat) {
    let px = |dx: f32| x + dx * s;
    let py = |dy: f32| y + dy * s;

    ellipse(p, px(0.), py(1.5), 30. * s, 4.4 * s, c.shadow);

    let mut tail = Path::new();
    tail.move_to(px(21.), py(-8.))
        .cubic_to(px(30.), py(-10.), px(32.), py(-20.), px(24.), py(-21.));
    p.stroke_path(&tail, round_stroke(5.8 * s), c.white);

    let mut body = Path::new();
    body.move_to(px(-20.), py(0.))
        .cubic_to(px(-20.), py(-14.), px(-6.), py(-22.), px(8.), py(-21.))
        .cubic_to(px(21.), py(-20.), px(26.), py(-10.), px(24.), py(0.))
        .close();
    p.fill_path(&body, FillRule::NonZero, c.shade);

    let mut back = Path::new();
    back.move_to(px(-17.), py(-2.))
        .cubic_to(px(-16.), py(-15.), px(-4.), py(-21.), px(9.), py(-20.))
        .cubic_to(px(20.), py(-19.), px(24.), py(-11.), px(22.), py(-2.))
        .close();
    p.fill_path(&back, FillRule::NonZero, c.white);

    ellipse(p, px(-24.), py(-2.2), 8.2 * s, 3.0 * s, c.white);

    let (hx, hy) = (px(-16.), py(-19.));
    ellipse(p, hx, hy, 10. * s, 8.8 * s, c.white);
    ellipse(p, hx - 9. * s, hy + 2. * s, 5.2 * s, 3.8 * s, c.white);

    let mut ear = Path::new();
    ear.move_to(hx + 3. * s, hy - 6. * s)
        .cubic_to(hx + 11. * s, hy - 3. * s, hx + 11. * s, hy + 7. * s, hx + 4. * s, hy + 8. * s)
        .cubic_to(hx, hy + 6. * s, hx, hy - 2. * s, hx + 3. * s, hy - 6. * s)
        .close();
    p.fill_path(&ear, FillRule::NonZero, c.ear);

    ellipse(p, hx - 13.2 * s, hy + 0.8 * s, 2.0 * s, 1.6 * s, c.nose);
    ellipse(p, hx - 5.2 * s, hy - 1.8 * s, 1.4 * s, 1.5 * s, c.nose);
}
