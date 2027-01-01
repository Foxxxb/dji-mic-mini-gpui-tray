//! The tray flyout: a frameless, always-on-top card rendered with GPUI Kit.
//!
//! Mirrors the original tkinter widget (296x208 light card) but scoped to the
//! taskbar battery monitor: connection status, TX battery gauge, smoothed
//! percentage estimate, charging state and the last update time. The card is
//! anchored above the taskbar tray icon, like a system flyout.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::label::Label;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId, HWND_TOPMOST,
    IsWindowVisible, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, SetForegroundWindow,
    SetWindowPos, ShowWindow,
};

use crate::state::{SharedState, Snapshot, StatusKind};
use crate::tray::AppEvent;

/// Logical window size, including a 10px transparent margin for the shadow.
pub const PANEL_W: f32 = 316.0;
pub const PANEL_H: f32 = 168.0;
const INSET: f32 = 10.0;
const CARD_W: f32 = 296.0;
const CARD_H: f32 = 148.0;

const CARD_BG: u32 = 0xffffff;
const BORDER: u32 = 0xe3e6eb;
const TEXT: u32 = 0x111827;
const MUTED: u32 = 0x6b7280;
const FAINT: u32 = 0x9ca3af;
const TRACK: u32 = 0xeceff3;
const DIVIDER: u32 = 0xeef0f3;
const BLUE: u32 = 0x2563eb;
const GREEN: u32 = 0x16a34a;
const AMBER: u32 = 0xd97706;
const RED: u32 = 0xdc2626;

pub struct PanelView {
    shared: Arc<SharedState>,
    snapshot: Snapshot,
    focus_handle: FocusHandle,
    events: smol::channel::Sender<AppEvent>,
}

impl PanelView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        shared: Arc<SharedState>,
        events: smol::channel::Sender<AppEvent>,
    ) -> Self {
        let snapshot = shared.snapshot();
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);

        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let alive = this.update(cx, |view, cx| {
                    let snap = view.shared.snapshot();
                    if snap != view.snapshot {
                        view.snapshot = snap;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            shared,
            snapshot,
            focus_handle,
            events,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        hide_panel_window(window);
        cx.notify();
    }
}

pub fn hwnd_of(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(h) => Some(h.hwnd.get() as HWND),
        _ => None,
    }
}

pub fn is_panel_visible(window: &Window) -> bool {
    hwnd_of(window).is_some_and(|h| unsafe { IsWindowVisible(h) != 0 })
}

pub fn hide_panel_window(window: &Window) {
    if let Some(hwnd) = hwnd_of(window) {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Shows the panel anchored above the taskbar widget (or tray icon).
pub fn show_panel_above_tray(window: &mut Window, cx: &mut App, anchor: Option<[f32; 4]>) {
    show_window_above_tray(window, cx, anchor, PANEL_W, PANEL_H);
}

/// Shows a card window anchored above the taskbar widget (or tray icon): the
/// card's right edge lines up with the anchor and its bottom sits just above
/// the taskbar. Falls back to the work-area corner when the anchor is unknown.
pub fn show_window_above_tray(
    window: &mut Window,
    cx: &mut App,
    anchor: Option<[f32; 4]>,
    logical_w: f32,
    logical_h: f32,
) {
    let Some(hwnd) = hwnd_of(window) else {
        return;
    };
    let scale = window.scale_factor();
    let mut outer = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut client = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(hwnd, &mut outer) } == 0
        || unsafe { GetClientRect(hwnd, &mut client) } == 0
    {
        return;
    }
    // DWM adds invisible resize borders around overlapped windows; keep the
    // content size exact when moving and resizing the window ourselves.
    let extra_w = ((outer.right - outer.left) - (client.right - client.left)).max(0) as f32;
    let extra_h = ((outer.bottom - outer.top) - (client.bottom - client.top)).max(0) as f32;
    let outer_w = (logical_w * scale + extra_w).round() as i32;
    let outer_h = (logical_h * scale + extra_h).round() as i32;

    let visible = window.display(cx).map(|d| d.visible_bounds());
    let (mut left, mut top);
    if let Some([_anchor_left, anchor_top, anchor_right, _anchor_bottom]) = anchor {
        let outer_right = anchor_right + extra_w * 0.5 + INSET * scale;
        let outer_bottom = anchor_top - 8.0 * scale + extra_h * 0.5 + INSET * scale;
        left = outer_right - outer_w as f32;
        top = outer_bottom - outer_h as f32;
    } else if let Some(v) = &visible {
        left = (v.origin.x.as_f32() + v.size.width.as_f32() - logical_w - 12.0) * scale;
        top = (v.origin.y.as_f32() + v.size.height.as_f32() - logical_h - 12.0) * scale;
    } else {
        left = 100.0;
        top = 100.0;
    }

    if let Some(v) = &visible {
        let area_left = v.origin.x.as_f32() * scale;
        let area_top = v.origin.y.as_f32() * scale;
        let area_right = area_left + v.size.width.as_f32() * scale;
        let area_bottom = area_top + v.size.height.as_f32() * scale;
        left = left.clamp(area_left, (area_right - outer_w as f32).max(area_left));
        top = top.clamp(area_top, (area_bottom - outer_h as f32).max(area_top));
    }

    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            left.round() as i32,
            top.round() as i32,
            outer_w,
            outer_h,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        ShowWindow(hwnd, SW_SHOW);
        activate(hwnd);
    }
}

/// Brings the panel to the foreground and gives it keyboard focus. Windows
/// only honours SetForegroundWindow from the process that owns the current
/// foreground window or received the last input, so attach to the foreground
/// thread's input queue first.
fn activate(hwnd: HWND) {
    unsafe {
        let foreground = GetForegroundWindow();
        let foreground_thread = if foreground.is_null() {
            0
        } else {
            GetWindowThreadProcessId(foreground, std::ptr::null_mut())
        };
        let current_thread = GetCurrentThreadId();
        let attached = foreground_thread != 0
            && foreground_thread != current_thread
            && AttachThreadInput(current_thread, foreground_thread, 1) != 0;
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        if attached {
            AttachThreadInput(current_thread, foreground_thread, 0);
        }
    }
}

impl Render for PanelView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.snapshot.clone();
        let tx = snap.tx.as_ref();
        let online = snap.online;

        let dot_color = match snap.status_kind {
            StatusKind::Online => rgb(GREEN),
            StatusKind::Stale => rgb(AMBER),
            StatusKind::Error => rgb(RED),
        };

        let gauge = tx.map(|t| t.gauge);
        let pct = snap.percent_est.or_else(|| tx.and_then(|t| t.percent));
        let charging = tx.is_some_and(|t| t.charging);

        let fill_color = if charging {
            rgb(GREEN)
        } else if gauge.is_some_and(|g| g >= 6) {
            rgb(RED)
        } else if gauge == Some(5) {
            rgb(AMBER)
        } else {
            rgb(BLUE)
        };
        let fill_frac = gauge
            .map(|g| ((8.0 - g as f32) / 7.0).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        let fill_width = (102.0 * fill_frac).max(if gauge.is_some() { 10.0 } else { 0.0 });

        let (chip_bg, chip_fg, chip_text) = if tx.is_none() {
            (0xf3f4f6, MUTED, "无数据")
        } else if charging {
            (0xe8f7ee, GREEN, "充电中")
        } else {
            (0xf3f4f6, MUTED, "未充电")
        };

        let gauge_text = match gauge {
            Some(g) => format!("{g}/7"),
            None => "—".to_string(),
        };
        let pct_text = match pct {
            Some(p) => format!("~{p}%"),
            None => String::new(),
        };
        let tx_label = match tx {
            Some(t) => format!("发射器 TX{}", t.unit),
            None => "发射器".to_string(),
        };
        let tx_hint = if tx.is_some() {
            None
        } else if online {
            Some("发射器未开机或不在范围内")
        } else {
            Some("等待接收器状态帧…")
        };
        let updated_text = match snap.updated {
            Some((h, m, s)) => format!("更新 {h:02}:{m:02}:{s:02}"),
            None => "更新 —".to_string(),
        };

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(26.0))
            .child(
                Label::new("DJI Mic Mini")
                    .text_size(px(15.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(TEXT)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        Button::new("open-settings")
                            .ghost()
                            .compact()
                            .label("设置")
                            .on_click(cx.listener(|this, _, _window, _cx| {
                                let _ = this.events.try_send(AppEvent::OpenSettings);
                            })),
                    )
                    .child(
                        Button::new("close-panel")
                            .ghost()
                            .compact()
                            .label("✕")
                            .on_click(cx.listener(|this, _, window, cx| this.hide(window, cx))),
                    ),
            );

        let status_row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .h(px(20.0))
            .child(div().size(px(8.0)).rounded(px(4.0)).bg(dot_color))
            .child(
                Label::new(snap.status.clone())
                    .text_size(px(12.0))
                    .text_color(rgb(MUTED)),
            );

        let divider = || div().h(px(1.0)).my(px(6.0)).bg(rgb(DIVIDER)).flex_shrink_0();

        let bar = div()
            .w(px(102.0))
            .h(px(12.0))
            .rounded(px(5.0))
            .bg(rgb(TRACK))
            .overflow_hidden()
            .when(fill_width > 0.0, |el| {
                el.child(
                    div()
                        .h_full()
                        .w(px(fill_width))
                        .rounded(px(5.0))
                        .bg(fill_color),
                )
            });

        let tx_section = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .child(
                div().h(px(16.0)).child(
                    Label::new(tx_label)
                        .text_size(px(12.0))
                        .text_color(rgb(MUTED)),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(24.0))
                    .mt(px(4.0))
                    .gap(px(8.0))
                    .child(bar)
                    .child(
                        Label::new(gauge_text)
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(TEXT)),
                    )
                    .child(
                        Label::new(pct_text)
                            .text_size(px(12.0))
                            .text_color(rgb(MUTED)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .w(px(74.0))
                            .h(px(18.0))
                            .rounded(px(9.0))
                            .bg(rgb(chip_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Label::new(chip_text)
                                    .text_size(px(12.0))
                                    .text_color(rgb(chip_fg)),
                            ),
                    ),
            )
            .when_some(tx_hint, |el, hint| {
                el.child(
                    div().h(px(16.0)).mt(px(4.0)).child(
                        Label::new(hint)
                            .text_size(px(11.0))
                            .text_color(rgb(FAINT)),
                    ),
                )
            });

        let footer = div()
            .flex()
            .items_center()
            .h(px(14.0))
            .mt_auto()
            .child(
                Label::new(updated_text)
                    .text_size(px(11.0))
                    .text_color(rgb(FAINT)),
            );

        let card = div()
            .id("card")
            .w(px(CARD_W))
            .h(px(CARD_H))
            .flex()
            .flex_col()
            .px(px(16.0))
            .pt(px(10.0))
            .pb(px(8.0))
            .bg(rgb(CARD_BG))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(13.0))
            .shadow_md()
            .overflow_hidden()
            .child(header)
            .child(status_row)
            .child(divider())
            .child(tx_section)
            .child(divider())
            .child(footer);

        div()
            .id("panel-root")
            .size_full()
            .p(px(INSET))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    this.hide(window, cx);
                }
            }))
            .child(card)
    }
}
