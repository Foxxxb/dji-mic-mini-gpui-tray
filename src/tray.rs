//! Windows notification-area (taskbar tray) icon and context menu.
//!
//! The tray icon owns a hidden Win32 window, so it lives on a dedicated thread
//! with its own message pump. Its click/menu callbacks are forwarded to the
//! GPUI thread through a channel; the icon and tooltip are refreshed from the
//! shared device state on every pump tick.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use smol::channel::Sender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
};

use crate::icon::{ICON_SIZE, render};
use crate::state::{IconStyle, SharedState, SharedUi, Snapshot, save_ui};

#[derive(Debug, Clone)]
pub enum AppEvent {
    TogglePanel,
    OpenSettings,
    Quit,
}

pub fn spawn(
    shared: Arc<SharedState>,
    ui: SharedUi,
    state_path: PathBuf,
    events: Sender<AppEvent>,
    quit: Arc<AtomicBool>,
    menu_requested: Arc<AtomicBool>,
) {
    thread::Builder::new()
        .name("dji-tray".into())
        .spawn(move || run(shared, ui, state_path, events, quit, menu_requested))
        .expect("spawn tray thread");
}

fn tooltip_text(snap: &Snapshot) -> String {
    match (&snap.tx, snap.online) {
        (Some(tx), true) => {
            let pct = snap
                .percent_est
                .or(tx.percent)
                .map(|p| format!("~{p}%"))
                .unwrap_or_else(|| "~?%".into());
            let charge = if tx.charging { "充电中" } else { "未充电" };
            format!(
                "DJI Mic Mini · TX{} {}/7 {pct} · {charge}",
                tx.unit, tx.gauge
            )
        }
        _ => "DJI Mic Mini · 未连接".into(),
    }
}

/// Windows 11 keeps new tray icons in the hidden overflow flyout. When the
/// shell has no visibility preference yet for this executable, mark it as
/// promoted so it sits directly on the taskbar (the same thing dragging it
/// out of the overflow does). An explicit user choice is left untouched.
fn promote_tray_icon() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let exe = exe.to_string_lossy().to_lowercase();
    let Ok(settings) = windows_registry::CURRENT_USER.open(r"Control Panel\NotifyIconSettings")
    else {
        return;
    };
    let Ok(keys) = settings.keys() else {
        return;
    };
    for name in keys {
        let Ok(key) = settings.open(&name) else {
            continue;
        };
        let Ok(path) = key.get_string("ExecutablePath") else {
            continue;
        };
        if path.to_lowercase() != exe {
            continue;
        }
        if key.get_u32("IsPromoted").is_ok() {
            continue;
        }
        let _ = key.set_u32("IsPromoted", 1);
    }
}

fn run(
    shared: Arc<SharedState>,
    ui: SharedUi,
    state_path: PathBuf,
    events: Sender<AppEvent>,
    quit: Arc<AtomicBool>,
    menu_requested: Arc<AtomicBool>,
) {
    let click_events = events.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            let _ = click_events.try_send(AppEvent::TogglePanel);
        }
    }));

    let menu_events = events.clone();
    let menu_ui = ui.clone();
    let menu_path = state_path.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id.0.as_str() {
        "show" => {
            let _ = menu_events.try_send(AppEvent::TogglePanel);
        }
        "settings" => {
            let _ = menu_events.try_send(AppEvent::OpenSettings);
        }
        "quit" => {
            let _ = menu_events.try_send(AppEvent::Quit);
        }
        "digits" => {
            let mut state = menu_ui.lock().unwrap();
            state.icon_style = state.icon_style.toggled();
            save_ui(&menu_path, &state);
        }
        _ => {}
    }));

    let menu = Menu::new();
    let show_item = MenuItem::with_id("show", "显示面板", true, None);
    let initial_style = ui.lock().unwrap().icon_style;
    let digits_item = CheckMenuItem::with_id(
        "digits",
        "图标上显示电量数字",
        true,
        initial_style == IconStyle::Digits,
        None,
    );
    let settings_item = MenuItem::with_id("settings", "设置…", true, None);
    let separator = PredefinedMenuItem::separator();
    let quit_item = MenuItem::with_id("quit", "退出", true, None);
    if let Err(err) = menu.append_items(&[
        &show_item,
        &digits_item,
        &settings_item,
        &separator,
        &quit_item,
    ]) {
        eprintln!("tray menu build failed: {err}");
        return;
    }

    let initial_rgba = render(initial_style, None, None, false, true);
    let initial_icon = match Icon::from_rgba(initial_rgba, ICON_SIZE, ICON_SIZE) {
        Ok(icon) => icon,
        Err(err) => {
            eprintln!("tray icon build failed: {err}");
            return;
        }
    };

    let tray = TrayIconBuilder::new()
        .with_id("dji-mic-mini")
        .with_icon(initial_icon)
        .with_tooltip("DJI Mic Mini · 正在连接…")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_menu_on_right_click(true)
        .build();
    let tray = match tray {
        Ok(tray) => tray,
        Err(err) => {
            eprintln!("tray icon create failed: {err}");
            return;
        }
    };

    // (style, offline, pct, gauge, charging)
    let mut last_icon: Option<(IconStyle, bool, Option<u8>, Option<u8>, bool)> = None;
    let mut last_tooltip = String::new();
    let mut last_checked = initial_style == IconStyle::Digits;
    let mut promoted_checked = false;

    while !quit.load(Ordering::Relaxed) {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if !promoted_checked {
            promoted_checked = true;
            promote_tray_icon();
        }

        if menu_requested.swap(false, Ordering::Relaxed) {
            tray.show_menu();
        }

        if let Some(rect) = tray.rect() {
            let left = rect.position.x as f32;
            let top = rect.position.y as f32;
            shared.set_tray_rect(Some([
                left,
                top,
                left + rect.size.width as f32,
                top + rect.size.height as f32,
            ]));
        }

        let snap = shared.snapshot();
        let style = ui.lock().unwrap().icon_style;
        let checked = style == IconStyle::Digits;
        if checked != last_checked {
            last_checked = checked;
            digits_item.set_checked(checked);
        }

        let offline = !snap.online || snap.tx.is_none();
        let (pct, gauge, charging) = match &snap.tx {
            Some(tx) => (snap.percent_est.or(tx.percent), Some(tx.gauge), tx.charging),
            None => (None, None, false),
        };
        let signature = (style, offline, pct, gauge, charging);
        if last_icon != Some(signature) {
            last_icon = Some(signature);
            let rgba = render(style, pct, gauge, charging, offline);
            if let Ok(icon) = Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE) {
                let _ = tray.set_icon(Some(icon));
            }
        }

        let tooltip = tooltip_text(&snap);
        if tooltip != last_tooltip {
            last_tooltip = tooltip.clone();
            let _ = tray.set_tooltip(Some(tooltip));
        }

        thread::sleep(Duration::from_millis(40));
    }

    drop(tray);
}
