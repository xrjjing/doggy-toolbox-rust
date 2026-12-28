//! macOS 原生材质。离屏或无原生图层时退回实色。
use cpui::{Ui, raw_window_handle::{HasWindowHandle, RawWindowHandle}};
use objc2::{ClassType, DeclaredClass, declare_class, msg_send_id, mutability, rc::Retained};
use objc2_app_kit::{NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions as Mask, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView};
use objc2_foundation::{MainThreadMarker, NSPoint};

declare_class!(
    struct Backdrop;
    unsafe impl ClassType for Backdrop {
        #[inherits(NSView)]
        type Super = NSVisualEffectView;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "DoggySidebarBackdrop";
    }
    impl DeclaredClass for Backdrop { type Ivars = (); }
    unsafe impl Backdrop {
        // 背景不能截走 winit 的点击、滚轮和拖拽。
        #[method(hitTest:)]
        fn hit_test(&self, _point: NSPoint) -> *mut NSView { std::ptr::null_mut() }
    }
);

#[derive(Default)]
pub(super) struct Glass(Option<(Retained<Backdrop>, bool)>);

impl Backdrop {
    // 应用可以独立于系统切换明暗，磨砂层也要跟随应用，否则深色下会透出浅灰底。
    fn apply_mode(&self, dark: bool) {
        unsafe {
            let name = if dark { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua };
            self.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
        }
    }
}

impl Glass {
    pub(super) fn update(&mut self, ui: &Ui<'_>, enabled: bool) -> bool {
        let dark = ui.theme().is_dark();
        if let Some((effect, current)) = &mut self.0 {
            if enabled && *current != dark {
                effect.apply_mode(dark);
                *current = dark;
            }
            effect.setHidden(!enabled);
            return enabled;
        }
        if !enabled { return false; }
        let Ok(handle) = ui.window_handle() else { return false };
        let RawWindowHandle::AppKit(mac) = handle.as_raw() else { return false };
        let Some(main) = MainThreadMarker::new() else { return false };
        // 只在主线程借用当前帧的内容视图。CPUI 向其添加绘制子层，材质置于该层下方，
        // 不替换 winit 的 contentView，也不把子视图挂到系统私有的窗口边框上。
        unsafe {
            let view = mac.ns_view.cast::<NSView>().as_ref();
            let this = main.alloc::<Backdrop>().set_ivars(());
            let effect: Retained<Backdrop> = msg_send_id![super(this), initWithFrame: view.bounds()];
            effect.setMaterial(NSVisualEffectMaterial::Popover);
            effect.apply_mode(dark);
            effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            effect.setState(NSVisualEffectState::Active);
            effect.setAutoresizingMask(Mask::NSViewWidthSizable | Mask::NSViewHeightSizable);
            effect.setWantsLayer(true);
            let Some(layer) = effect.layer() else { return false };
            layer.setZPosition(-1.);
            view.addSubview(&effect);
            self.0 = Some((effect, dark));
        }
        true
    }
}
