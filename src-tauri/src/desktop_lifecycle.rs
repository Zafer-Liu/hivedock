//! Closing the main window is a persisted choice, not an implicit shutdown.
use crate::telemetry_store::TelemetryStore;
use serde::{Deserialize, Serialize};
use std::sync::{atomic::{AtomicBool, AtomicU8, Ordering}, Mutex};
use std::time::Duration;
use tauri::{menu::{Menu, MenuItem}, tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent}, AppHandle, Emitter, Manager, Window};

const SETTING: &str = "desktop.close_behavior";
const TRAY_ID: &str = "workspace-tray";
const TRAY_TOOLTIP: &str = "HiveDock";
const CLOSE_EVENT: &str = "desktop-close-requested";
const TRAY_EVENT: &str = "desktop-tray-changed";
// Explorer can refuse an icon while the app is still starting.
const TRAY_RETRY_DELAYS: [Duration; 3] = [Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(8)];
// set_visible only posts the re-registration message.
const TRAY_SETTLE: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseBehavior { #[default] Ask, Background, Exit }
impl CloseBehavior {
    fn code(self) -> u8 { match self { Self::Ask => 0, Self::Background => 1, Self::Exit => 2 } }
    fn from_code(value: u8) -> Self { match value { 1 => Self::Background, 2 => Self::Exit, _ => Self::Ask } }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum CloseDecision { Prompt, Hide, Exit }
fn decide(behavior: CloseBehavior, tray_available: bool) -> CloseDecision {
    match behavior {
        CloseBehavior::Exit => CloseDecision::Exit,
        CloseBehavior::Background if tray_available => CloseDecision::Hide,
        _ => CloseDecision::Prompt,
    }
}

#[derive(Default)]
pub struct DesktopLifecycle {
    behavior: AtomicU8,
    pending: AtomicBool,
    tray_available: AtomicBool,
    tray_retrying: AtomicBool,
    write_lock: Mutex<()>,
}
// Keep native menu ownership separate from the pure close-policy state. In
// particular, policy tests must not link/drop Windows GUI control handles.
struct TrayMenu {
    open: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}
#[derive(Clone, Serialize)]
pub struct DesktopPreferences {
    close_behavior: CloseBehavior,
    close_pending: bool,
    tray_available: bool,
}
fn snapshot(app: &AppHandle) -> DesktopPreferences {
    let state = app.state::<DesktopLifecycle>();
    DesktopPreferences {
        close_behavior: CloseBehavior::from_code(state.behavior.load(Ordering::SeqCst)),
        close_pending: state.pending.load(Ordering::SeqCst),
        tray_available: state.tray_available.load(Ordering::SeqCst),
    }
}
fn read_behavior(store: &TelemetryStore) -> CloseBehavior {
    store.app_setting_get(SETTING).unwrap_or_default()
}
fn save_behavior(state: &DesktopLifecycle, store: &TelemetryStore, value: CloseBehavior) -> Result<(), String> {
    let _guard = state.write_lock.lock().map_err(|_| "Window preferences are busy".to_string())?;
    // Persist before changing the in-memory policy or hiding/exiting the app.
    store.app_setting_set(SETTING, &value)?;
    state.behavior.store(value.code(), Ordering::SeqCst);
    Ok(())
}
fn open_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
fn update_language(app: &AppHandle, language: &str) {
    if let Some(menu) = app.try_state::<TrayMenu>() {
        let english = language.starts_with("en");
        let _ = menu.open.set_text(if english { "Open HiveDock" } else { "打开 HiveDock" });
        let _ = menu.quit.set_text(if english { "Quit HiveDock" } else { "退出 HiveDock" });
    }
}

pub fn setup(app: &AppHandle) {
    let state = app.state::<DesktopLifecycle>();
    state.behavior.store(read_behavior(&app.state::<TelemetryStore>()).code(), Ordering::SeqCst);
    #[cfg(windows)]
    if let Some(window) = app.get_webview_window("main") {
        if let Ok(hwnd) = window.hwnd() {
            apply_native_window_icons(hwnd.0);
        }
    }
    // A failed tray never leaves the user with an unreachable hidden window.
    if let Err(error) = setup_tray(app) { eprintln!("[desktop] tray unavailable: {error}"); }
}

/// Bind DPI-matched ICON_BIG (taskbar / Alt+Tab) and ICON_SMALL (titlebar) directly
/// from the executable's embedded multi-resolution icon resource (ID 32512).
/// Tauri's tao backend only sets ICON_SMALL from a single decoded bitmap and leaves
/// ICON_BIG unset, which causes Windows to upscale a mismatched size on high-DPI displays.
#[cfg(windows)]
fn apply_native_window_icons(hwnd_raw: *mut std::ffi::c_void) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, SM_CXICON,
        SM_CXSMICON, SM_CYICON, SM_CYSMICON, WM_SETICON,
    };

    const TAURI_APP_ICON_RESOURCE_ID: usize = 32512;
    const BASE_DPI: u32 = 96;

    let hwnd: HWND = hwnd_raw;
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let module = GetModuleHandleW(std::ptr::null());
        if module.is_null() {
            return;
        }
        let dpi = match GetDpiForWindow(hwnd) {
            0 => BASE_DPI,
            value => value,
        };
        let metric_or = |index, base: i32| {
            let value = GetSystemMetricsForDpi(index, dpi);
            if value > 0 {
                value
            } else {
                ((base as u32) * dpi + BASE_DPI / 2) as i32 / BASE_DPI as i32
            }
        };
        let big_w = metric_or(SM_CXICON, 32);
        let big_h = metric_or(SM_CYICON, 32);
        let small_w = metric_or(SM_CXSMICON, 16);
        let small_h = metric_or(SM_CYSMICON, 16);
        let resource = TAURI_APP_ICON_RESOURCE_ID as *const u16;

        let big_icon = LoadImageW(module, resource, IMAGE_ICON, big_w, big_h, LR_SHARED);
        if !big_icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, big_icon as isize);
        }
        let small_icon = LoadImageW(module, resource, IMAGE_ICON, small_w, small_h, LR_SHARED);
        if !small_icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, small_icon as isize);
        }
    }
}
fn setup_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let open = MenuItem::with_id(app, "workspace-open", "打开 HiveDock", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "workspace-exit", "退出 HiveDock", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let icon = app.default_window_icon().ok_or("Application tray icon missing")?.clone();
    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon).tooltip(TRAY_TOOLTIP).menu(&menu).show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "workspace-open" => open_window(app),
            // Explicit tray Quit always exits, even if window-close means Background.
            "workspace-exit" => app.exit(0),
            _ => {},
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(event,
                TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }
                | TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }) {
                open_window(tray.app_handle());
            }
        }).build(app)?;
    app.manage(TrayMenu { open, quit });
    // tray-icon reports a built icon even when Explorer refused to show it.
    if registered(&tray) { mark_tray_ready(app); } else { schedule_tray_retry(app); }
    Ok(())
}
/// The shell, not the builder, decides whether the icon exists: NIM_MODIFY
/// fails while Explorer does not know this icon yet.
#[cfg(windows)]
fn registered(tray: &TrayIcon<tauri::Wry>) -> bool { tray.set_tooltip(Some(TRAY_TOOLTIP)).is_ok() }
#[cfg(not(windows))]
fn registered(_tray: &TrayIcon<tauri::Wry>) -> bool { true }
fn tray_ready(app: &AppHandle) -> bool {
    app.tray_by_id(TRAY_ID).is_some_and(|tray| registered(&tray))
}
fn mark_tray_ready(app: &AppHandle) {
    app.state::<DesktopLifecycle>().tray_available.store(true, Ordering::SeqCst);
    let _ = app.emit(TRAY_EVENT, snapshot(app));
}
fn mark_tray_missing(app: &AppHandle) {
    app.state::<DesktopLifecycle>().tray_available.store(false, Ordering::SeqCst);
    schedule_tray_retry(app);
}
/// At most one retry loop runs at a time. A late icon enables background
/// mode without restarting the app.
fn schedule_tray_retry(app: &AppHandle) {
    if app.state::<DesktopLifecycle>().tray_retrying.swap(true, Ordering::SeqCst) { return; }
    let app = app.clone();
    let _ = std::thread::spawn(move || {
        for delay in TRAY_RETRY_DELAYS {
            std::thread::sleep(delay);
            let Some(tray) = app.tray_by_id(TRAY_ID) else { break };
            if tray.set_visible(true).is_err() { continue; }
            std::thread::sleep(TRAY_SETTLE);
            if registered(&tray) { mark_tray_ready(&app); break; }
        }
        app.state::<DesktopLifecycle>().tray_retrying.store(false, Ordering::SeqCst);
    });
}
fn request_choice(window: &Window) {
    let state = window.app_handle().state::<DesktopLifecycle>();
    if state.pending.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
        // The frontend also reads close_pending after subscribing: an early close
        // before the webview listener is ready cannot lose the first-run prompt.
        if let Err(error) = window.emit(CLOSE_EVENT, snapshot(window.app_handle())) {
            state.pending.store(false, Ordering::SeqCst);
            eprintln!("[desktop] cannot request close choice: {error}");
        }
    }
}
pub fn on_window_event(window: &Window, event: &tauri::WindowEvent) {
    if window.label() != "main" { return; }
    match event {
        #[cfg(windows)]
        tauri::WindowEvent::ScaleFactorChanged { .. } => {
            if let Ok(hwnd) = window.hwnd() {
                apply_native_window_icons(hwnd.0);
            }
        }
        tauri::WindowEvent::CloseRequested { api, .. } => {
            api.prevent_close();
            let app = window.app_handle();
            let (behavior, tray_available) = {
                let state = app.state::<DesktopLifecycle>();
                (CloseBehavior::from_code(state.behavior.load(Ordering::SeqCst)), state.tray_available.load(Ordering::SeqCst))
            };
            match decide(behavior, tray_available) {
                CloseDecision::Prompt => request_choice(window),
                // Explorer can restart or drop the icon: never hide into a missing tray.
                CloseDecision::Hide if tray_ready(app) => { if window.hide().is_err() { request_choice(window); } },
                CloseDecision::Hide => { mark_tray_missing(app); request_choice(window); },
                CloseDecision::Exit => app.exit(0),
            }
        }
        _ => {}
    }
}

#[tauri::command]
pub fn desktop_preferences_get(app: AppHandle, language: Option<String>) -> DesktopPreferences {
    if let Some(language) = language { update_language(&app, &language); }
    snapshot(&app)
}
#[tauri::command]
pub fn desktop_preferences_set(app: AppHandle, close_behavior: CloseBehavior) -> Result<DesktopPreferences, String> {
    let state = app.state::<DesktopLifecycle>();
    if close_behavior == CloseBehavior::Background && !state.tray_available.load(Ordering::SeqCst) {
        return Err("System tray is unavailable; keep the window open or choose Quit".into());
    }
    save_behavior(&state, &app.state::<TelemetryStore>(), close_behavior)?;
    Ok(snapshot(&app))
}
#[tauri::command]
pub fn desktop_close_cancel(app: AppHandle) {
    app.state::<DesktopLifecycle>().pending.store(false, Ordering::SeqCst);
}
#[tauri::command]
pub fn desktop_close_resolve(app: AppHandle, action: CloseBehavior) -> Result<DesktopPreferences, String> {
    if !app.state::<DesktopLifecycle>().pending.load(Ordering::SeqCst) { return Err("No window close is pending".into()); }
    if action == CloseBehavior::Ask { return Err("Choose Background or Quit".into()); }
    if action == CloseBehavior::Background && !tray_ready(&app) {
        mark_tray_missing(&app);
        return Err("System tray is unavailable; the window has been kept open".into());
    }
    let state = app.state::<DesktopLifecycle>();
    save_behavior(&state, &app.state::<TelemetryStore>(), action)?;
    if action == CloseBehavior::Background {
        let window = app.get_webview_window("main").ok_or("Main window is unavailable")?;
        window.hide().map_err(|error| error.to_string())?;
    }
    state.pending.store(false, Ordering::SeqCst);
    let result = snapshot(&app);
    if action == CloseBehavior::Exit { app.exit(0); }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_close_asks_and_missing_tray_never_hides() {
        assert_eq!(decide(CloseBehavior::default(), true), CloseDecision::Prompt);
        assert_eq!(decide(CloseBehavior::Background, false), CloseDecision::Prompt);
        assert_eq!(decide(CloseBehavior::Background, true), CloseDecision::Hide);
        assert_eq!(decide(CloseBehavior::Exit, true), CloseDecision::Exit);
        assert_eq!(decide(CloseBehavior::Exit, false), CloseDecision::Exit);
    }
    #[test]
    fn choices_persist_and_can_be_reset_to_ask() {
        let store = TelemetryStore::in_memory();
        let state = DesktopLifecycle::default();
        assert_eq!(read_behavior(&store), CloseBehavior::Ask);
        for value in [CloseBehavior::Background, CloseBehavior::Exit, CloseBehavior::Ask] {
            save_behavior(&state, &store, value).unwrap();
            assert_eq!(read_behavior(&store), value);
            assert_eq!(CloseBehavior::from_code(state.behavior.load(Ordering::SeqCst)), value);
        }
        store.app_setting_set(SETTING, &"unknown").unwrap();
        assert_eq!(read_behavior(&store), CloseBehavior::Ask);
    }
    #[test]
    fn repeated_close_requests_have_one_pending_choice() {
        let state = DesktopLifecycle::default();
        assert!(state.pending.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok());
        assert!(state.pending.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err());
        state.pending.store(false, Ordering::SeqCst);
        assert!(state.pending.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_ok());
    }
}
