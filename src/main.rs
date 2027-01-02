// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod icon;
mod panel;
mod reader;
mod settings;
mod smooth;
mod state;
mod taskbar;
mod tray;
mod winusb;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::*;
use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;

use crate::panel::{PANEL_H, PANEL_W, PanelView};
use crate::settings::{SETTINGS_H, SETTINGS_W, SettingsView};
use crate::state::{SharedState, SharedUi, load_ui, state_file};
use crate::tray::AppEvent;
use crate::winusb::{Device, FrameCheck, ReadOutcome, TxInfo, decode_status, frame_check, is_status_frame};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--probe") {
        std::process::exit(probe());
    }
    if args.iter().any(|a| a == "--smooth-path") {
        println!("{}", smooth::source_path().display());
        return;
    }
    if args.iter().any(|a| a == "--trace") {
        std::process::exit(trace());
    }
    if already_running() {
        eprintln!("DJI Mic Mini GPUI Tray 已在运行");
        return;
    }

    let state_path = state_file();
    let ui: SharedUi = Arc::new(Mutex::new(load_ui(&state_path)));
    let shared = Arc::new(SharedState::new());
    reader::spawn(shared.clone());
    smooth::spawn(shared.clone());

    let quit = Arc::new(AtomicBool::new(false));
    let menu_requested = Arc::new(AtomicBool::new(false));
    let (events_tx, events_rx) = smol::channel::unbounded::<AppEvent>();
    let panel_events = events_tx.clone();
    taskbar::spawn(shared.clone(), events_tx.clone(), menu_requested.clone());
    tray::spawn(
        shared.clone(),
        ui.clone(),
        state_path.clone(),
        events_tx,
        quit.clone(),
        menu_requested,
    );

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            let (x, y) = default_dock_position(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(x), px(y)),
                    size: size(px(PANEL_W), px(PANEL_H)),
                })),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };

            let opened = {
                let shared = shared.clone();
                gpui_kit::open_window(options, cx, move |window, cx| {
                    cx.new(|cx| PanelView::new(window, cx, shared.clone(), panel_events.clone()))
                })
            };

            let (sx, sy) = default_settings_position(cx);
            let settings_options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(sx), px(sy)),
                    size: size(px(SETTINGS_W), px(SETTINGS_H)),
                })),
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: false,
                show: false,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            };
            let opened_settings = gpui_kit::open_window(settings_options, cx, move |window, cx| {
                cx.new(|cx| SettingsView::new(window, cx))
            });

            let shared = shared.clone();
            let quit = quit.clone();
            cx.spawn(async move |cx| {
                let opened_res = opened.await;
                let Ok((handle, view)) = opened_res else {
                    return;
                };
                let Ok((settings_handle, settings_view)) = opened_settings.await else {
                    return;
                };
                while let Ok(event) = events_rx.recv().await {
                    match event {
                        AppEvent::TogglePanel => {
                            let res = handle.update(cx, |_, window, cx| {
                                if panel::is_panel_visible(window) {
                                    panel::hide_panel_window(window);
                                } else {
                                    let anchor = shared.widget_rect().or_else(|| shared.tray_rect());
                                    panel::show_panel_above_tray(window, cx, anchor);
                                    let _ = view.update(cx, |panel, cx| panel.focus(window, cx));
                                }
                            });
                            if let Err(e) = res {
                                eprintln!("toggle update failed: {e:?}");
                            }
                            let _ = view.update(cx, |_, cx| cx.notify());
                        }
                        AppEvent::OpenSettings => {
                            let res = settings_handle.update(cx, |_, window, cx| {
                                if panel::is_panel_visible(window) {
                                    panel::hide_panel_window(window);
                                } else {
                                    let anchor =
                                        shared.widget_rect().or_else(|| shared.tray_rect());
                                    settings::show_settings_above_tray(window, cx, anchor);
                                    let _ = settings_view.update(cx, |view, cx| {
                                        view.refresh(cx);
                                        view.focus(window, cx);
                                    });
                                }
                            });
                            if let Err(e) = res {
                                eprintln!("settings update failed: {e:?}");
                            }
                            let _ = settings_view.update(cx, |_, cx| cx.notify());
                        }
                        AppEvent::Quit => {
                            quit.store(true, Ordering::Relaxed);
                            cx.update(|cx| cx.quit());
                            break;
                        }
                    }
                }
            })
            .detach();
        });
}

fn default_dock_position(cx: &App) -> (f32, f32) {
    if let Some(display) = cx.primary_display() {
        let visible = display.visible_bounds();
        let left = visible.origin.x.as_f32();
        let top = visible.origin.y.as_f32();
        let x = left + visible.size.width.as_f32() - PANEL_W - 12.0;
        let y = top + visible.size.height.as_f32() - PANEL_H - 12.0;
        return (x.max(left), y.max(top));
    }
    (100.0, 100.0)
}

fn default_settings_position(cx: &App) -> (f32, f32) {
    if let Some(display) = cx.primary_display() {
        let visible = display.visible_bounds();
        let left = visible.origin.x.as_f32();
        let top = visible.origin.y.as_f32();
        let x = left + visible.size.width.as_f32() - SETTINGS_W - 12.0;
        let y = top + visible.size.height.as_f32() - SETTINGS_H - 12.0;
        return (x.max(left), y.max(top));
    }
    (100.0, 100.0)
}

fn already_running() -> bool {
    let name: Vec<u16> = "Local\\DjiMicMiniGpuiTray"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            return false;
        }
        GetLastError() == ERROR_ALREADY_EXISTS
    }
}

/// Prints every gauge/charging change straight from the device, for
/// diagnosing level transitions (`dji-mic-gpui-tray.exe --trace`).
fn trace() -> i32 {
    let device = match Device::open(300) {
        Ok(d) => d,
        Err(msg) => {
            eprintln!("{msg}");
            return 1;
        }
    };
    let mut buf: Vec<u8> = Vec::new();
    let mut last: Option<(u8, u8, bool)> = None;
    loop {
        match device.read_chunk(500) {
            ReadOutcome::Timeout => continue,
            ReadOutcome::Error(code) => {
                eprintln!("read error {code}");
                return 1;
            }
            ReadOutcome::Data(chunk) => {
                buf.extend_from_slice(&chunk);
                loop {
                    match frame_check(&buf) {
                        FrameCheck::Valid(len) => {
                            let frame: Vec<u8> = buf.drain(..len).collect();
                            if is_status_frame(&frame) {
                                for tx in decode_status(&frame) {
                                    let key = (tx.unit, tx.gauge, tx.charging);
                                    if last != Some(key) {
                                        last = Some(key);
                                        let (h, m, s) = state::local_clock();
                                        println!(
                                            "{h:02}:{m:02}:{s:02} unit={} gauge={} level={}/6 charging={}",
                                            tx.unit,
                                            tx.gauge,
                                            tx.level(),
                                            tx.charging
                                        );
                                    }
                                }
                            }
                        }
                        FrameCheck::Incomplete(_) => break,
                        FrameCheck::Invalid => {
                            let start = if buf.first() == Some(&0x55) { 1 } else { 0 };
                            match buf[start..].iter().position(|&b| b == 0x55) {
                                Some(p) => {
                                    buf.drain(..start + p);
                                }
                                None => {
                                    if start == 1 {
                                        buf.drain(..1);
                                    } else {
                                        buf.clear();
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// One-shot snapshot straight from the device, for verifying the reader
/// without the UI (`dji-mic-gpui-tray.exe --probe`).
fn probe() -> i32 {
    let device = match Device::open(300) {
        Ok(d) => d,
        Err(msg) => {
            println!("{}", serde_json::json!({ "error": msg }));
            return 1;
        }
    };
    let mut buf: Vec<u8> = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut best: Option<TxInfo> = None;
    while Instant::now() < deadline {
        match device.read_chunk(300) {
            ReadOutcome::Timeout => continue,
            ReadOutcome::Error(code) => {
                println!(
                    "{}",
                    serde_json::json!({ "error": format!("read error {code}") })
                );
                return 1;
            }
            ReadOutcome::Data(chunk) => {
                buf.extend_from_slice(&chunk);
                loop {
                    match frame_check(&buf) {
                        FrameCheck::Valid(len) => {
                            let frame: Vec<u8> = buf.drain(..len).collect();
                            if is_status_frame(&frame) {
                                let txs = decode_status(&frame);
                                if let Some(tx) = txs.into_iter().find(|t| t.unit == 1) {
                                    best = Some(tx);
                                    break;
                                }
                            }
                        }
                        FrameCheck::Incomplete(_) => break,
                        FrameCheck::Invalid => {
                            let start = if buf.first() == Some(&0x55) { 1 } else { 0 };
                            match buf[start..].iter().position(|&b| b == 0x55) {
                                Some(p) => {
                                    buf.drain(..start + p);
                                }
                                None => {
                                    if start == 1 {
                                        buf.drain(..1);
                                    } else {
                                        buf.clear();
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }
                if best.is_some() {
                    break;
                }
            }
        }
    }
    match best {
        Some(tx) => {
            println!(
                "{}",
                serde_json::json!({
                    "unit": tx.unit,
                    "gauge": tx.gauge,
                    "level": tx.level(),
                    "charging": tx.charging,
                })
            );
            0
        }
        None => {
            println!(
                "{}",
                serde_json::json!({ "error": "no status frame received" })
            );
            1
        }
    }
}
