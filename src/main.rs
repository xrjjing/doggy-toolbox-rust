mod ai;
mod backup;
mod desktop;
mod images;
mod ledger;
mod store;
mod tasks;
mod toolbox;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (db, file) = store::open()?;
    let app = desktop::Desktop::load(&db, file)?;
    let (light, dark) = app.themes();
    let options = cpui::Options::new("狗狗百宝箱")
        .size(1220, 810)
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
