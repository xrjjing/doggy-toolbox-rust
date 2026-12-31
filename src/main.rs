mod ai;
mod backup;
mod desktop;
mod images;
mod ledger;
mod store;
mod tasks;
mod toolbox;

/// 默认窗口取主屏可用区域的八成多，小屏不溢出，大屏不显空。
fn window_size_for(visible: Option<(f32, f32)>) -> (f32, f32) {
    const FALLBACK: (f32, f32) = (1280., 860.);
    const MIN: (f32, f32) = (1010., 660.);
    const MAX: (f32, f32) = (1480., 960.);
    let Some((width, height)) = visible else { return FALLBACK };
    ((width * 0.82).clamp(MIN.0, MAX.0).round(), (height * 0.86).clamp(MIN.1, MAX.1).round())
}

#[cfg(target_os = "macos")]
fn main_screen_visible() -> Option<(f32, f32)> {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::MainThreadMarker;
    let screen = NSScreen::mainScreen(MainThreadMarker::new()?)?;
    let frame = screen.visibleFrame();
    Some((frame.size.width as f32, frame.size.height as f32))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (db, file) = store::open()?;
    let app = desktop::Desktop::load(&db, file)?;
    #[cfg(target_os = "macos")]
    let visible = main_screen_visible();
    #[cfg(not(target_os = "macos"))]
    let visible = None;
    let (width, height) = window_size_for(visible);
    let (light, dark) = app.themes();
    let options = cpui::Options::new("狗狗百宝箱")
        .size(width, height)
        .centered()
        .min_size(1010, 660)
        .icon(cpui::Bitmap::from_png(include_bytes!(
            "../assets/brand.png"
        ))?)
        .integrated_title_bar(cfg!(target_os = "macos"))
        .transparent(cfg!(target_os = "macos"))
        .fonts(app.fonts())
        .themes(light, dark)
        .appearance(app.appearance())
        .zoom(app.zoom());
    cpui::run(options, desktop::Window::new(db, app))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::window_size_for;

    #[test]
    fn default_window_size_scales_with_screen_and_stays_in_bounds() {
        // 本机 1880×1120 可用区域：取上限 1480×960。
        assert_eq!(window_size_for(Some((1880., 1120.))), (1480., 960.));
        // 小屏不超出可用区域比例，也不低于最小尺寸。
        assert_eq!(window_size_for(Some((1280., 800.))), (1050., 688.));
        assert_eq!(window_size_for(Some((900., 600.))), (1010., 660.));
        // 拿不到屏幕信息时退回固定默认值。
        assert_eq!(window_size_for(None), (1280., 860.));
    }
}
