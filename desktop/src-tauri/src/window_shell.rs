use crate::telemetry::{LiveSpeedState, MetricProvenance};
use serde::Serialize;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
        Mutex, OnceLock,
    },
};
use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

static APPLIED_MATERIAL: OnceLock<Mutex<HashMap<String, (String, Option<bool>)>>> = OnceLock::new();
static LAST_POPOVER_BLUR_MS: AtomicI64 = AtomicI64::new(0);
static POPOVER_DRAGGING: AtomicBool = AtomicBool::new(false);
static DRAG_GENERATION: AtomicU64 = AtomicU64::new(0);
static ORB_RESTORE_ON_POPOVER_HIDE: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
pub fn windows_10() -> bool {
    static COMPAT: OnceLock<bool> = OnceLock::new();
    *COMPAT.get_or_init(|| windows_version::OsVersion::current().build < 22000)
}

pub fn is_popover_dragging() -> bool {
    POPOVER_DRAGGING.load(Ordering::SeqCst)
}

fn emit_widgets_changed(app: &AppHandle) {
    let orb = app
        .get_webview_window("orb")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    let popover = app
        .get_webview_window("popover")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    let _ = app.emit(
        "prism://widgets-changed",
        serde_json::json!({ "orb": orb, "popover": popover }),
    );
}

/// Hardware-VSync native drag for frameless translucent floating windows (Popover, Orb, HUD).
/// On Windows, avoids both tao's broken `PostMessageW(WM_NCLBUTTONDOWN, HTCAPTION)` AND
/// 15.6ms `sleep()` jitter / cross-thread synchronous `SetWindowPos` stalls by locking each
/// move to `DwmFlush()` (exact monitor refresh rate) with `SWP_ASYNCWINDOWPOS | SWP_NOSENDCHANGING`.
pub fn start_widget_drag(window: WebviewWindow) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{POINT, RECT},
            Graphics::Dwm::DwmFlush,
            UI::{
                Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, VK_LBUTTON},
                WindowsAndMessaging::{
                    GetCursorPos, GetWindowRect, IsWindow, SetWindowPos, SWP_ASYNCWINDOWPOS,
                    SWP_NOACTIVATE, SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER,
                },
            },
        };
        let hwnd_raw = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
        let is_popover = window.label() == "popover";
        let label = window.label().to_string();
        let app_handle = window.app_handle().clone();
        let gen = DRAG_GENERATION.fetch_add(1, Ordering::SeqCst).wrapping_add(1);

        let mut start_pt = POINT { x: 0, y: 0 };
        let mut start_rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe {
            let _ = ReleaseCapture();
            if GetCursorPos(&mut start_pt) == 0
                || GetWindowRect(hwnd_raw as _, &mut start_rect) == 0
            {
                return window.start_dragging().map_err(|e| e.to_string());
            }
            if ((GetAsyncKeyState(VK_LBUTTON as i32) as u16) & 0x8000) == 0 {
                return Ok(());
            }
        }

        if is_popover {
            POPOVER_DRAGGING.store(true, Ordering::SeqCst);
        }

        std::thread::spawn(move || {
            let mut last_x = start_rect.left;
            let mut last_y = start_rect.top;
            let mut moved = false;
            let started = std::time::Instant::now();
            loop {
                if DRAG_GENERATION.load(Ordering::SeqCst) != gen
                    || started.elapsed() > std::time::Duration::from_secs(60)
                {
                    break;
                }
                unsafe {
                    if IsWindow(hwnd_raw as _) == 0 {
                        break;
                    }
                    if ((GetAsyncKeyState(VK_LBUTTON as i32) as u16) & 0x8000) == 0 {
                        break;
                    }
                    let mut cur = POINT { x: 0, y: 0 };
                    if GetCursorPos(&mut cur) != 0 {
                        let nx = start_rect.left + (cur.x - start_pt.x);
                        let ny = start_rect.top + (cur.y - start_pt.y);
                        if nx != last_x || ny != last_y {
                            last_x = nx;
                            last_y = ny;
                            moved = true;
                            let _ = SetWindowPos(
                                hwnd_raw as _,
                                std::ptr::null_mut(),
                                nx,
                                ny,
                                0,
                                0,
                                SWP_NOSIZE
                                    | SWP_NOZORDER
                                    | SWP_NOACTIVATE
                                    | SWP_NOSENDCHANGING
                                    | SWP_ASYNCWINDOWPOS,
                            );
                        }
                    }
                    // Wait for exact hardware DWM VSync (60/120/144/240Hz); fallback only if DWM unavailable.
                    if DwmFlush() != 0 {
                        std::thread::sleep(std::time::Duration::from_millis(4));
                    }
                }
            }
            // Final clean settling update so WebView2 refreshes screen bounds once after drag ends.
            if moved {
                unsafe {
                    if IsWindow(hwnd_raw as _) != 0 {
                        let _ = SetWindowPos(
                            hwnd_raw as _,
                            std::ptr::null_mut(),
                            last_x,
                            last_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
                        );
                    }
                }
            }
            if is_popover && DRAG_GENERATION.load(Ordering::SeqCst) == gen {
                POPOVER_DRAGGING.store(false, Ordering::SeqCst);
            }
            let _ = app_handle.emit_to(&label, "prism://drag-ended", ());
        });
        Ok(())
    }
    #[cfg(not(windows))]
    {
        window.start_dragging().map_err(|e| e.to_string())
    }
}

#[cfg(windows)]
fn apply_rounded_dwm_corners(win: &WebviewWindow) {
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    if let Ok(hwnd) = win.hwnd() {
        let pref = DWMWCP_ROUND;
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd.0 as _,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &pref as *const _ as _,
                std::mem::size_of_val(&pref) as u32,
            );
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FocusSessionPayload {
    pub provider: String,
    pub session_id: String,
    pub session_path: Option<String>,
}

// All popover layouts share the same CSS glass. Keep Windows from adding a
// second acrylic layer when switching layouts or changing the theme.
#[cfg(any(windows, test))]
fn material_mode<'a>(label: &str, mode: &'a str) -> &'a str {
    match (label, mode) {
        ("popover", "liquid") => "transparent",
        _ => mode,
    }
}

fn sync_popover_material(window: &WebviewWindow) {
    let (mode, dark) = APPLIED_MATERIAL
        .get()
        .and_then(|cache| cache.lock().ok()?.get("main").cloned())
        .unwrap_or_else(|| ("liquid".to_owned(), None));
    apply_window_material(window, &mode, dark);
}

#[test]
fn all_liquid_popovers_bypass_windows_acrylic_without_changing_main() {
    assert_eq!(material_mode("popover", "liquid"), "transparent");
    assert_eq!(material_mode("main", "liquid"), "liquid");
    for mode in ["pure", "balanced"] {
        assert_eq!(material_mode("popover", mode), mode);
    }
}

/// Applies true translucent iOS/macOS 26 Liquid Glass (macOS) or Win11 hardware-accelerated
/// translucent Acrylic (`DWMSBT_TRANSIENTWINDOW`) so wallpaper & behind windows visibly refract through.
/// Skips redundant clear/rebuild when the exact same `(mode, dark)` is already active on that window.
pub fn apply_window_material(window: &WebviewWindow, mode: &str, dark: Option<bool>) {
    #[cfg(windows)]
    let mode = material_mode(window.label(), mode);
    let key = (mode.to_string(), dark);
    let cache = APPLIED_MATERIAL.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(mut guard) = cache.lock() {
        if guard.get(window.label()) == Some(&key) {
            return;
        }
        guard.insert(window.label().to_string(), key);
    }
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{
            apply_liquid_glass, apply_vibrancy, clear_liquid_glass, clear_vibrancy,
            LiquidGlassOptions, NSGlassEffectViewStyle, NSVisualEffectMaterial,
            NSVisualEffectState,
        };
        let _ = dark;
        let _ = clear_liquid_glass(window);
        let _ = clear_vibrancy(window);
        match mode {
            "liquid" => {
                // Use Apple's Clear Liquid Glass style for maximum crystal translucency on macOS 26+
                let opts = LiquidGlassOptions::new(NSGlassEffectViewStyle::Clear);
                if apply_liquid_glass(window, opts).is_err() {
                    let _ = apply_vibrancy(
                        window,
                        NSVisualEffectMaterial::HudWindow,
                        Some(NSVisualEffectState::Active),
                        Some(20.0),
                    );
                }
            }
            "balanced" => {
                let _ = apply_vibrancy(
                    window,
                    NSVisualEffectMaterial::Sidebar,
                    Some(NSVisualEffectState::FollowsWindowActiveState),
                    Some(14.0),
                );
            }
            _ => {}
        }
    }

    #[cfg(target_os = "windows")]
    {
        use window_vibrancy::{apply_acrylic, apply_mica, clear_acrylic, clear_mica};
        let _ = window.set_theme(match dark {
            Some(true) => Some(tauri::Theme::Dark),
            Some(false) => Some(tauri::Theme::Light),
            None => None,
        });
        // Win10's legacy Acrylic compositor stalls during resize and scrolling.
        // Neither the main window nor the popover uses a DWM backdrop there.
        if windows_10() {
            return;
        }
        let _ = clear_acrylic(window);
        let _ = clear_mica(window);
        match mode {
            "liquid" => {
                // Ultra-clear translucent frosted acrylic glass (low tint alpha so background visibly refracts!)
                let tint = if dark == Some(true) {
                    Some((12, 16, 26, 56))
                } else {
                    Some((255, 255, 255, 28))
                };
                if apply_acrylic(window, tint).is_err() {
                    let _ = apply_mica(window, dark);
                }
            }
            "balanced" => {
                let _ = apply_mica(window, dark);
            }
            _ => {}
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, mode, dark);
    }
}

pub fn setup_tray(app: &AppHandle) -> Result<(), String> {
    let open_popover = MenuItemBuilder::with_id("toggle_popover", "实时状态浮窗")
        .build(app)
        .map_err(|e| e.to_string())?;
    let open_main = MenuItemBuilder::with_id("open_main", "打开 PrismDeck 主工作台")
        .build(app)
        .map_err(|e| e.to_string())?;
    let open_history = MenuItemBuilder::with_id("open_history", "打开用量历史")
        .build(app)
        .map_err(|e| e.to_string())?;
    let toggle_orb = MenuItemBuilder::with_id("toggle_orb", "显示 / 隐藏悬浮球")
        .build(app)
        .map_err(|e| e.to_string())?;
    let toggle_taskbar = MenuItemBuilder::with_id("toggle_taskbar", "显示 / 隐藏嵌入任务栏")
        .build(app)
        .map_err(|e| e.to_string())?;
    let quit = MenuItemBuilder::with_id("quit", "退出 PrismDeck")
        .build(app)
        .map_err(|e| e.to_string())?;

    let menu = MenuBuilder::new(app)
        .items(&[
            &open_popover,
            &open_main,
            &open_history,
            &toggle_orb,
            &toggle_taskbar,
            &quit,
        ])
        .build()
        .map_err(|e| e.to_string())?;

    let mut builder = TrayIconBuilder::with_id("prism-tray")
        .menu(&menu)
        .tooltip("PrismDeck · 液态玻璃 AI Agent 控制台")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "toggle_popover" => {
                let _ = toggle_popover_window(app);
            }
            "open_main" => {
                show_main_window(app);
            }
            "open_history" => {
                open_page_in_main(app, "history");
            }
            "toggle_orb" => {
                let _ = toggle_orb_window(app);
            }
            "toggle_taskbar" => {
                let _ = toggle_taskbar_window(app, 0);
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = toggle_popover_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn update_tray_live_status(app: &AppHandle, live: &LiveSpeedState) {
    let Some(tray) = app.tray_by_id("prism-tray") else {
        return;
    };
    let prefix = if live.speed_provenance == MetricProvenance::Estimated {
        "≈"
    } else {
        ""
    };
    let speed = live.output_tok_per_sec.filter(|_| live.active);
    let label = if let Some(tps) = speed {
        format!("PrismDeck · {} {prefix}{tps:.1} tok/s", live.provider)
    } else if live.active {
        format!("PrismDeck · {} 运行中", live.provider)
    } else {
        format!("PrismDeck · {}", live.note)
    };
    let _ = tray.set_tooltip(Some(&label));

    #[cfg(target_os = "macos")]
    {
        let title = if let Some(tps) = speed {
            format!(" {prefix}{tps:.0} tok/s")
        } else if live.active {
            " ●".to_string()
        } else {
            String::new()
        };
        let _ = tray.set_title(Some(&title));
    }
}

fn set_visible(window: &WebviewWindow, visible: bool) -> Result<(), String> {
    #[cfg(windows)]
    if window.label() == "taskbar" && windows_10() {
        // Tao's show/hide rebuilds the original top-level WS_CAPTION styles.
        // Preserve the child frame and avoid taking focus from the active app.
        use windows_sys::Win32::{
            Foundation::RECT,
            Graphics::Gdi::GetWindowRgnBox,
            UI::WindowsAndMessaging::{ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE},
        };
        let hwnd = window.hwnd().map_err(|e| e.to_string())?;
        // If Explorer isn't ready, do not show an unclipped rectangle on the desktop.
        if visible && unsafe { GetWindowRgnBox(hwnd.0 as _, &mut RECT::default()) } == 0 {
            return Err("暂时无法停靠到 Windows 10 水平任务栏，请检查任务栏位置后重试。".into());
        }
        unsafe {
            ShowWindow(
                hwnd.0 as _,
                if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
            )
        };
        let _ = window.emit_to(window.label(), "prism://window-visible", visible);
        return Ok(());
    }
    if visible {
        window.show()
    } else {
        window.hide()
    }
    .map_err(|e| e.to_string())?;
    let _ = window.emit_to(window.label(), "prism://window-visible", visible);
    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = set_visible(&win, true);
        let _ = win.set_focus();
    }
}

pub fn open_page_in_main(app: &AppHandle, page: &str) {
    show_main_window(app);
    let _ = app.emit_to("main", "prism://navigate-page", page.to_string());
}

// Keep the nearest edges anchored, even on monitors to the left of the primary.
fn anchored(start: i32, old: i32, new: i32, origin: i32, extent: i32) -> i32 {
    let closer_to_end = start - origin > origin + extent - (start + old);
    let pos = if closer_to_end { start + old - new } else { start };
    pos.clamp(origin, origin + (extent - new).max(0))
}

pub fn resize_widget(window: &WebviewWindow, layout: &str) -> Result<(), tauri::Error> {
    let (w, h) = match (window.label(), layout) {
        ("orb", "dial") => (116., 116.),
        ("orb", "pill") => (194., 64.),
        ("orb", "tile") => (96., 86.),
        ("popover", "full") => (368., 660.),
        ("popover", "trend") => (340., 240.),
        ("popover", "mini") => (288., 104.),
        _ => return Ok(()),
    };
    let Some(monitor) = window.current_monitor()? else { return Ok(()) };
    let area = monitor.work_area();
    let scale = window.scale_factor()?;
    let pos = window.outer_position()?;
    let old = window.outer_size()?;
    let width = ((w * scale).round() as u32).min(area.size.width);
    let height = ((h * scale).round() as u32).min(area.size.height);
    let x = anchored(pos.x, old.width as i32, width as i32, area.position.x, area.size.width as i32);
    let y = anchored(pos.y, old.height as i32, height as i32, area.position.y, area.size.height as i32);
    window.set_size(tauri::PhysicalSize::new(width, height))?;
    window.set_position(PhysicalPosition::new(x, y))
}

#[test]
fn widget_resize_preserves_edges_and_clamps_to_work_area() {
    assert_eq!(anchored(20, 368, 288, 0, 1920), 20);
    assert_eq!(anchored(1520, 368, 288, 0, 1920), 1600);
    assert_eq!(anchored(-310, 288, 368, -1920, 1920), -390);
    assert_eq!(anchored(800, 104, 660, 0, 900), 240);
    assert_eq!(anchored(-10, 116, 194, 0, 900), 0);
}

/// Floating Circular Liquid Glass Speedometer Orb (mutually exclusive with Popover!)
pub fn ensure_orb_window(app: &AppHandle, show: bool) -> Result<bool, String> {
    if show {
        // Orb and Popover never coexist: hide Popover first if visible.
        ORB_RESTORE_ON_POPOVER_HIDE.store(false, Ordering::SeqCst);
        if let Some(pop) = app.get_webview_window("popover") {
            if pop.is_visible().unwrap_or(false) {
                let _ = set_visible(&pop, false);
            }
        }
    } else {
        ORB_RESTORE_ON_POPOVER_HIDE.store(false, Ordering::SeqCst);
    }

    if let Some(orb) = app.get_webview_window("orb") {
        set_visible(&orb, show)?;
        emit_widgets_changed(app);
        return Ok(show);
    }
    if !show {
        emit_widgets_changed(app);
        return Ok(false);
    }

    // Generous 116x116 transparent canvas around the 84x84 glass lens so ambient glow & drop shadow never clip!
    let orb = WebviewWindowBuilder::new(app, "orb", WebviewUrl::App("index.html#orb".into()))
        .title("PrismDeck Orb")
        .inner_size(116.0, 116.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .build()
        .map_err(|e| e.to_string())?;

    // Place cleanly near bottom-right above taskbar
    if let Ok(Some(mon)) = orb.current_monitor() {
        let size = mon.size();
        let scale = mon.scale_factor();
        let orb_px = (116.0 * scale) as i32;
        let margin_x = (18.0 * scale) as i32;
        let margin_y = (68.0 * scale) as i32;
        let x = (size.width as i32 - orb_px - margin_x).max(20);
        let y = (size.height as i32 - orb_px - margin_y).max(20);
        let origin = mon.position();
        let _ = orb.set_position(PhysicalPosition::new(origin.x + x, origin.y + y));
    }
    #[cfg(windows)]
    apply_toolwindow_style(&orb, false);
    emit_widgets_changed(app);
    Ok(true)
}

pub fn toggle_orb_window(app: &AppHandle) -> Result<bool, String> {
    if let Some(orb) = app.get_webview_window("orb") {
        if orb.is_visible().unwrap_or(false) {
            ORB_RESTORE_ON_POPOVER_HIDE.store(false, Ordering::SeqCst);
            set_visible(&orb, false)?;
            emit_widgets_changed(app);
            return Ok(false);
        }
    }
    ensure_orb_window(app, true)
}

/// Compact Agent-Speed-style Translucent Liquid Glass Live Popover Panel.
/// Mutually exclusive with the Floating Orb: opening Popover hides Orb, and closing Popover restores it!
pub fn toggle_popover_window(app: &AppHandle) -> Result<bool, String> {
    let now = crate::telemetry::now_ms();
    if let Some(pop) = app.get_webview_window("popover") {
        if pop.is_visible().unwrap_or(false) {
            set_visible(&pop, false)?;
            if ORB_RESTORE_ON_POPOVER_HIDE.swap(false, Ordering::SeqCst) {
                if let Some(orb) = app.get_webview_window("orb") {
                    let _ = set_visible(&orb, true);
                }
            }
            emit_widgets_changed(app);
            return Ok(false);
        }
        // Prevent click-bounce when clicking tray/orb while popover just auto-hid on focus loss.
        if now.saturating_sub(LAST_POPOVER_BLUR_MS.load(Ordering::SeqCst)) < 220 {
            return Ok(false);
        }
        // Hide Orb cleanly while Popover is expanded so they never coexist.
        if let Some(orb) = app.get_webview_window("orb") {
            if orb.is_visible().unwrap_or(false) {
                ORB_RESTORE_ON_POPOVER_HIDE.store(true, Ordering::SeqCst);
                let _ = set_visible(&orb, false);
            }
        }
        // Keep the position chosen by dragging while this window exists.
        set_visible(&pop, true)?;
        pop.set_focus().map_err(|e| e.to_string())?;
        emit_widgets_changed(app);
        return Ok(true);
    }

    // Hide Orb cleanly before spawning Popover.
    if let Some(orb) = app.get_webview_window("orb") {
        if orb.is_visible().unwrap_or(false) {
            ORB_RESTORE_ON_POPOVER_HIDE.store(true, Ordering::SeqCst);
            let _ = set_visible(&orb, false);
        }
    }

    if let Some(cache) = APPLIED_MATERIAL.get() {
        if let Ok(mut guard) = cache.lock() {
            guard.remove("popover");
        }
    }
    let pop =
        WebviewWindowBuilder::new(app, "popover", WebviewUrl::App("index.html#popover".into()))
            .title("PrismDeck Live")
            .inner_size(368.0, 660.0)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .build()
            .map_err(|e| e.to_string())?;

    sync_popover_material(&pop);
    #[cfg(windows)]
    {
        apply_toolwindow_style(&pop, false);
        apply_rounded_dwm_corners(&pop);
    }
    position_popover_above_taskbar(&pop);
    let _ = pop.set_focus();
    emit_widgets_changed(app);
    Ok(true)
}

pub fn hide_popover_on_blur(app: &AppHandle) {
    if let Some(pop) = app.get_webview_window("popover") {
        if pop.is_visible().unwrap_or(false) {
            LAST_POPOVER_BLUR_MS.store(crate::telemetry::now_ms(), Ordering::SeqCst);
            let _ = set_visible(&pop, false);
            if ORB_RESTORE_ON_POPOVER_HIDE.swap(false, Ordering::SeqCst) {
                if let Some(orb) = app.get_webview_window("orb") {
                    let _ = set_visible(&orb, true);
                }
            }
            emit_widgets_changed(app);
        }
    }
}

/// Switch the Windows main window between integrated and system title bars.
pub fn set_frameless_titlebar(app: &AppHandle, enabled: bool) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        if let Some(main) = app.get_webview_window("main") {
            main.set_decorations(!enabled).map_err(|e| e.to_string())?;
        }
        Ok(enabled)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, enabled);
        Ok(false)
    }
}

fn position_popover_above_taskbar(pop: &WebviewWindow) {
    if let Ok(Some(mon)) = pop.current_monitor() {
        let size = mon.size();
        let scale = mon.scale_factor();
        let w = (368.0 * scale) as i32;
        let h = (660.0 * scale) as i32;
        let margin_x = (18.0 * scale) as i32;
        let margin_y = (62.0 * scale) as i32;
        let x = (size.width as i32 - w - margin_x).max(12);
        let y = (size.height as i32 - h - margin_y).max(16);
        let origin = mon.position();
        let _ = pop.set_position(PhysicalPosition::new(origin.x + x, origin.y + y));
    }
}

/// Windows Taskbar Embedded Slim Glass Pill (docks cleanly inside Windows Taskbar beside TrayNotifyWnd!)
pub fn ensure_taskbar_window(app: &AppHandle, show: bool, offset_x: i32) -> Result<bool, String> {
    #[cfg(not(windows))]
    {
        let _ = (app, show, offset_x);
        return Ok(false);
    }
    #[cfg(windows)]
    {
        if let Some(tb) = app.get_webview_window("taskbar") {
            if show {
                dock_to_windows_taskbar(&tb, offset_x);
            }
            set_visible(&tb, show)?;
            return Ok(show);
        }
        if !show {
            return Ok(false);
        }
        let compat = windows_10();
        let tb =
            WebviewWindowBuilder::new(app, "taskbar", WebviewUrl::App("index.html#taskbar".into()))
                .title(if compat { "" } else { "PrismDeck Taskbar" })
                .inner_size(198.0, 38.0)
                .decorations(false)
                .visible(!compat)
                .transparent(!compat)
                .shadow(false)
                .always_on_top(true)
                .skip_taskbar(true)
                .resizable(false)
                .build()
                .map_err(|e| e.to_string())?;

        apply_toolwindow_style(&tb, true);
        dock_to_windows_taskbar(&tb, offset_x);
        if compat {
            set_visible(&tb, true)?;
        }
        Ok(true)
    }
}

pub fn toggle_taskbar_window(app: &AppHandle, offset_x: i32) -> Result<bool, String> {
    if let Some(tb) = app.get_webview_window("taskbar") {
        if tb.is_visible().unwrap_or(false) {
            set_visible(&tb, false)?;
            return Ok(false);
        }
        #[cfg(windows)]
        dock_to_windows_taskbar(&tb, offset_x);
        set_visible(&tb, true)?;
        return Ok(true);
    }
    ensure_taskbar_window(app, true, offset_x)
}

#[cfg(windows)]
pub fn apply_toolwindow_style(win: &WebviewWindow, no_activate: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST,
    };
    if let Ok(hwnd) = win.hwnd() {
        unsafe {
            let mut ex = GetWindowLongPtrW(hwnd.0 as _, GWL_EXSTYLE);
            ex |= (WS_EX_TOOLWINDOW | WS_EX_TOPMOST) as isize;
            if no_activate {
                ex |= WS_EX_NOACTIVATE as isize;
            }
            SetWindowLongPtrW(hwnd.0 as _, GWL_EXSTYLE, ex);
        }
    }
}

#[cfg(any(windows, test))]
fn taskbar_left(left: i32, notify: i32, width: i32, scale: f64, offset: i32) -> i32 {
    let latest = notify - width - (8.0 * scale).round() as i32;
    let preferred = notify - width - (20.0 * scale).round() as i32;
    preferred.saturating_add(offset).min(latest).max(left + 8)
}

#[test]
fn taskbar_reserves_the_notification_area_even_with_a_positive_offset() {
    assert_eq!(taskbar_left(0, 1663, 198, 1., 0), 1445);
    assert_eq!(taskbar_left(0, 1663, 198, 1., 500), 1457);
    assert_eq!(taskbar_left(-1920, -300, 297, 1.5, -20), -647);
    assert_eq!(taskbar_left(0, 1663, 198, 1., i32::MIN), 8);
}

#[cfg(windows)]
fn taskbar_dimensions(scale: f64, tray_height: i32, compat: bool) -> (i32, i32) {
    // On Win10 the HWND itself is the pill. Win11 retains its transparent gutters.
    let (width, height) = if compat { (194., 32.) } else { (198., 38.) };
    let height = (height * scale) as i32;
    ((width * scale).round() as i32, height.min(tray_height))
}

#[cfg(windows)]
unsafe fn prepare_win10_pill(
    hwnd: windows_sys::Win32::Foundation::HWND,
    width: i32,
    height: i32,
) -> bool {
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{CreateRoundRectRgn, DeleteObject, GetWindowRgnBox, SetWindowRgn},
        UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, GWL_STYLE, WS_CAPTION,
            WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE, WS_EX_WINDOWEDGE,
            WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
        },
    };
    // SetParent alone doesn't remove the former top-level non-client area.
    let mut changed = false;
    for (key, mask) in [
        (
            GWL_STYLE,
            WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX,
        ),
        (
            GWL_EXSTYLE,
            WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE | WS_EX_DLGMODALFRAME,
        ),
    ] {
        let style = GetWindowLongPtrW(hwnd, key);
        if style & mask as isize != 0 {
            SetWindowLongPtrW(hwnd, key, style & !(mask as isize));
            changed = true;
        }
    }
    // A child WebView can lose per-pixel alpha under Win10 Explorer. Clip both
    // painting and hit testing, updating only on initial dock or size/DPI change.
    let mut bounds = RECT::default();
    if GetWindowRgnBox(hwnd, &mut bounds) == 0 || bounds.right != width || bounds.bottom != height {
        let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, height, height);
        if !region.is_null() && SetWindowRgn(hwnd, region, 1) == 0 {
            // Windows owns the region only after a successful SetWindowRgn.
            DeleteObject(region);
        }
    }
    changed
}

#[cfg(all(test, windows))]
#[test]
fn win10_pill_removes_native_frame_and_clips_only_the_corners() {
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Graphics::Gdi::{CreateRectRgn, DeleteObject, GetWindowRgn, PtInRegion},
        UI::WindowsAndMessaging::*,
    };
    assert_eq!(taskbar_dimensions(1., 40, false), (198, 38));
    assert_eq!(taskbar_dimensions(1., 30, true), (194, 30));
    assert_eq!(taskbar_dimensions(1.5, 60, true), (291, 48));
    unsafe {
        let class = windows_sys::w!("STATIC");
        let parent = CreateWindowExW(
            0,
            class,
            null_mut(),
            WS_POPUP,
            0,
            0,
            600,
            80,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        assert!(!parent.is_null());
        let child = CreateWindowExW(
            WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_NOACTIVATE,
            class,
            null_mut(),
            WS_CHILD | WS_CAPTION | WS_SYSMENU | WS_THICKFRAME,
            0,
            0,
            198,
            38,
            parent,
            null_mut(),
            null_mut(),
            null_mut(),
        );
        assert!(!child.is_null());
        let region = CreateRectRgn(0, 0, 0, 0);
        assert!(!region.is_null());
        for (i, (w, h)) in [(194, 32), (194, 30), (243, 40), (291, 48)]
            .into_iter()
            .enumerate()
        {
            assert_eq!(prepare_win10_pill(child, w, h), i == 0);
            let style = GetWindowLongPtrW(child, GWL_STYLE) as u32;
            let ex = GetWindowLongPtrW(child, GWL_EXSTYLE) as u32;
            assert_eq!(
                style & (WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_CHILD),
                WS_CHILD
            );
            assert_eq!(
                ex & (WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_NOACTIVATE),
                WS_EX_NOACTIVATE
            );
            assert_ne!(GetWindowRgn(child, region), 0);
            assert_eq!(PtInRegion(region, 0, 0), 0);
            assert_eq!(PtInRegion(region, w - 1, h - 1), 0);
            assert_ne!(PtInRegion(region, w - 1, h / 2), 0);
            assert_eq!(PtInRegion(region, w, h / 2), 0);
            assert_ne!(PtInRegion(region, w / 2, h - 1), 0);
            assert_eq!(PtInRegion(region, w / 2, h), 0);
        }
        DeleteObject(region);
        DestroyWindow(parent);
    }
}

#[cfg(windows)]
pub fn dock_to_windows_taskbar(win: &WebviewWindow, offset_x: i32) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{
            FindWindowExW, FindWindowW, GetWindow, GetWindowRect, SetWindowPos, GW_HWNDPREV,
            HWND_TOPMOST, SWP_NOACTIVATE,
        },
    };
    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    let Ok(hwnd) = win.hwnd() else { return };
    let scale = win.scale_factor().unwrap_or(1.0);
    let compat = windows_10();

    unsafe {
        let tray_cls = wide("Shell_TrayWnd");
        let tray_hwnd = FindWindowW(tray_cls.as_ptr(), std::ptr::null());
        if tray_hwnd.is_null() {
            return;
        }
        let mut tray_rect: RECT = std::mem::zeroed();
        if GetWindowRect(tray_hwnd, &mut tray_rect) == 0 {
            return;
        }
        let notify_cls = wide("TrayNotifyWnd");
        let notify_hwnd = FindWindowExW(
            tray_hwnd,
            std::ptr::null_mut(),
            notify_cls.as_ptr(),
            std::ptr::null(),
        );
        let mut anchor_right = tray_rect.right - (300.0 * scale) as i32;
        if !notify_hwnd.is_null() {
            let mut notify_rect: RECT = std::mem::zeroed();
            if GetWindowRect(notify_hwnd, &mut notify_rect) != 0
                && notify_rect.left > tray_rect.left
            {
                anchor_right = notify_rect.left;
            }
        }
        let tray_h = tray_rect.bottom - tray_rect.top;
        if tray_h <= 0 || tray_h > tray_rect.right - tray_rect.left { return; }
        let (w_px, h_px) = taskbar_dimensions(scale, tray_h, compat);
        let x = taskbar_left(tray_rect.left, anchor_right, w_px, scale, offset_x);
        let y = tray_rect.top + (tray_h - h_px) / 2;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetParent,SetParent,GetWindowLongPtrW,SetWindowLongPtrW,GWL_STYLE,WS_CHILD,WS_POPUP,HWND_TOP,SWP_FRAMECHANGED};
        let widget = hwnd.0 as _;
        if GetParent(widget) != tray_hwnd {
            let old=GetWindowLongPtrW(widget,GWL_STYLE);
            SetWindowLongPtrW(widget,GWL_STYLE,(old & !(WS_POPUP as isize)) | WS_CHILD as isize);
            SetParent(widget,tray_hwnd);
            if GetParent(widget)!=tray_hwnd {SetWindowLongPtrW(widget,GWL_STYLE,old);}
        }
        let frame_changed = compat && prepare_win10_pill(widget, w_px, h_px);
        if GetParent(widget)==tray_hwnd {
            let mut current:RECT=std::mem::zeroed();
            if !frame_changed && GetWindowRect(widget,&mut current)!=0 && (current.left,current.top,current.right,current.bottom)==(x,y,x+w_px,y+h_px) {
                // Explorer can raise its XAML host without changing our rectangle.
                use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SWP_NOMOVE, SWP_NOSIZE, SWP_ASYNCWINDOWPOS};
                let mut sibling = GetWindow(widget, GW_HWNDPREV);
                for _ in 0..64 {
                    if sibling.is_null() { break; }
                    let mut r: RECT = std::mem::zeroed();
                    if IsWindowVisible(sibling) != 0 && GetWindowRect(sibling, &mut r) != 0
                        && r.left < current.right && r.right > current.left
                        && r.top < current.bottom && r.bottom > current.top {
                        SetWindowPos(widget, HWND_TOP, 0, 0, 0, 0,
                            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_ASYNCWINDOWPOS);
                        break;
                    }
                    sibling = GetWindow(sibling, GW_HWNDPREV);
                }
                return;
            }
            SetWindowPos(widget,HWND_TOP,x-tray_rect.left,y-tray_rect.top,w_px,h_px,SWP_NOACTIVATE|SWP_FRAMECHANGED);
            return;
        }
        let mut current: RECT = std::mem::zeroed();
        if !frame_changed && GetWindowRect(hwnd.0 as _, &mut current) != 0
            && (current.left, current.top, current.right, current.bottom)
                == (x, y, x + w_px, y + h_px)
        {
            // Only restore z-order if Explorer actually moved above the widget.
            let mut above = hwnd.0 as _;
            for _ in 0..256 {
                above = GetWindow(above, GW_HWNDPREV);
                if above.is_null() || above == tray_hwnd {
                    break;
                }
            }
            if above != tray_hwnd {
                return;
            }
        }
        let flags = SWP_NOACTIVATE | if frame_changed { SWP_FRAMECHANGED } else { 0 };
        SetWindowPos(hwnd.0 as _, HWND_TOPMOST, x, y, w_px, h_px, flags);
    }
}

/// Gentle background keeper so the embedded Taskbar pill stays cleanly visible above Windows Taskbar.
pub fn spawn_taskbar_zorder_keeper(
    app: AppHandle,
    offset_x_provider: impl Fn() -> i32 + Send + 'static,
) {
    #[cfg(windows)]
    {
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(3));
            if let Some(tb) = app.get_webview_window("taskbar") {
                if tb.is_visible().unwrap_or(false) {
                    dock_to_windows_taskbar(&tb, offset_x_provider());
                }
            }
        });
    }
    #[cfg(not(windows))]
    {
        let _ = (app, offset_x_provider);
    }
}

pub fn focus_session_in_main(
    app: &AppHandle,
    provider: String,
    session_id: String,
    session_path: Option<String>,
) -> Result<(), String> {
    show_main_window(app);
    app.emit_to(
        "main",
        "prism://focus-session",
        FocusSessionPayload {
            provider,
            session_id,
            session_path,
        },
    )
    .map_err(|e| e.to_string())
}
