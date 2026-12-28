//! macOS 只注册 ⌥D，不监听其他按键。收到本应用的热键后，在后台读取当前选区。
use std::{ffi::c_void, ptr::{null_mut, null}, sync::mpsc};

type Handle = *mut c_void;
type Selection = Result<String, String>;

#[repr(C)]
#[derive(Default, PartialEq)]
struct KeyId { signature: u32, id: u32 }
const KEY: KeyId = KeyId { signature: u32::from_be_bytes(*b"Dggy"), id: 1 };
#[repr(C)]
struct EventType { class: u32, kind: u32 }

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Handle;
    fn RegisterEventHotKey(code: u32, modifiers: u32, id: KeyId, target: Handle, options: u32, key: *mut Handle) -> i32;
    fn UnregisterEventHotKey(key: Handle) -> i32;
    fn InstallEventHandler(target: Handle, handler: extern "C" fn(Handle, Handle, Handle) -> i32, count: u32, events: *const EventType, context: Handle, out: *mut Handle) -> i32;
    fn RemoveEventHandler(handler: Handle) -> i32;
    fn GetEventParameter(event: Handle, name: u32, ty: u32, actual: *mut u32, size: u32, length: *mut u32, data: Handle) -> i32;
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> Handle;
    fn AXUIElementCopyAttributeValue(element: Handle, key: Handle, result: *mut Handle) -> i32;
    fn AXUIElementGetTypeID() -> usize;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: *const c_void, string: *const std::ffi::c_char, encoding: u32) -> Handle;
    fn CFStringGetTypeID() -> usize;
    fn CFGetTypeID(value: Handle) -> usize;
    fn CFRelease(value: Handle);
}

// Create/Copy 返回的对象各自持有一次引用；提前返回时也要释放。
struct Owned(Handle);
impl Drop for Owned {
    fn drop(&mut self) { unsafe { CFRelease(self.0) } }
}
impl Owned {
    fn attribute(&self, name: &std::ffi::CStr, expected: usize) -> Option<Self> {
        unsafe {
            let raw = CFStringCreateWithCString(null(), name.as_ptr(), 0x08000100);
            if raw.is_null() { return None; }
            let key = Owned(raw);
            let mut result = null_mut();
            if AXUIElementCopyAttributeValue(self.0, key.0, &mut result) != 0 || result.is_null() { return None; }
            let value = Owned(result);
            (CFGetTypeID(value.0) == expected).then_some(value)
        }
    }
}

fn selected_text() -> Selection {
    unsafe {
        if !AXIsProcessTrusted() {
            return Err("请在系统设置的「隐私与安全性 → 辅助功能」中允许当前应用取词。".into());
        }
        let system = AXUIElementCreateSystemWide();
        if system.is_null() { return Err("无法访问系统选区。".into()); }
        let focus = Owned(system).attribute(c"AXFocusedUIElement", AXUIElementGetTypeID())
            .ok_or("无法读取当前控件，请重新选中文字。")?;
        let text = focus.attribute(c"AXSelectedText", CFStringGetTypeID())
            .ok_or("没有选中文字，或当前应用不支持辅助功能取词。")?;
        // CFString 和 NSString 可桥接；先核对类型，在释放引用前复制为 Rust 字符串。
        Ok((&*text.0.cast::<objc2_foundation::NSString>()).to_string())
    }
}

// Carbon 在主线程分发，使用线程局部通道避免向系统借出可悬空的 Rust 指针。
thread_local! { static SIGNAL: std::cell::RefCell<Option<mpsc::SyncSender<()>>> = const { std::cell::RefCell::new(None) }; }
extern "C" fn pressed(_: Handle, event: Handle, _: Handle) -> i32 {
    let mut id = KeyId::default();
    let status = unsafe { GetEventParameter(event, u32::from_be_bytes(*b"----"), u32::from_be_bytes(*b"hkid"), null_mut(), size_of::<KeyId>() as u32, null_mut(), (&raw mut id).cast()) };
    if status != 0 || id != KEY { return -9874; }
    SIGNAL.with_borrow(|tx| { if let Some(tx) = tx { let _ = tx.try_send(()); } });
    0
}

pub(super) struct Hotkey {
    key: Handle,
    handler: Handle,
    results: mpsc::Receiver<Selection>,
}
impl Hotkey {
    pub(super) fn register(waker: cpui::Waker) -> Result<Self, String> {
        let (mut key, mut handler) = (null_mut(), null_mut());
        let event = EventType { class: u32::from_be_bytes(*b"keyb"), kind: 5 };
        unsafe {
            let target = GetApplicationEventTarget();
            // kVK_ANSI_D + optionKey；注册失败时保留原应用的快捷键。
            if RegisterEventHotKey(0x02, 1 << 11, KEY, target, 0, &mut key) != 0 {
                return Err("无法注册 ⌥D，请检查快捷键是否已被占用。".into());
            }
            if InstallEventHandler(target, pressed, 1, &event, null_mut(), &mut handler) != 0 {
                UnregisterEventHotKey(key);
                return Err("无法接收系统快捷键。".into());
            }
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let (out, results) = mpsc::channel();
        let hotkey = Self { key, handler, results };
        std::thread::Builder::new().name("selection".into()).spawn(move || {
            while rx.recv().is_ok() {
                if out.send(selected_text()).is_err() { break; }
                waker.wake();
            }
        }).map_err(|_| "无法启动取词任务。")?;
        SIGNAL.with_borrow_mut(|slot| *slot = Some(tx));
        Ok(hotkey)
    }

    pub(super) fn receive(&self) -> Option<Selection> { self.results.try_recv().ok() }
}
impl Drop for Hotkey {
    fn drop(&mut self) {
        SIGNAL.with_borrow_mut(|slot| *slot = None);
        unsafe {
            UnregisterEventHotKey(self.key);
            RemoveEventHandler(self.handler);
        }
    }
}
