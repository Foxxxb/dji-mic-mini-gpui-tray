// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

//! Settings flyout: a compact card with the start-with-Windows toggle.

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::label::Label;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::autostart;
use crate::panel::{hide_panel_window, show_window_above_tray};

/// Logical window size, including a 10px transparent margin for the shadow.
pub const SETTINGS_W: f32 = 340.0;
pub const SETTINGS_H: f32 = 160.0;
const INSET: f32 = 10.0;
const CARD_W: f32 = 320.0;
const CARD_H: f32 = 140.0;

const CARD_BG: u32 = 0xffffff;
const BORDER: u32 = 0xe3e6eb;
const TEXT: u32 = 0x111827;
const MUTED: u32 = 0x6b7280;
const DIVIDER: u32 = 0xeef0f3;
const RED: u32 = 0xdc2626;

pub struct SettingsView {
    focus_handle: FocusHandle,
    autostart: bool,
    error: Option<String>,
}

impl SettingsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Self {
            focus_handle,
            autostart: autostart::is_enabled(),
            error: None,
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.autostart = autostart::is_enabled();
        self.error = None;
        cx.notify();
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        hide_panel_window(window);
        cx.notify();
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(26.0))
            .child(
                Label::new("设置")
                    .text_size(px(15.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(TEXT)),
            )
            .child(
                Button::new("close-settings")
                    .ghost()
                    .compact()
                    .label("✕")
                    .on_click(cx.listener(|this, _, window, cx| this.hide(window, cx))),
            );

        let divider = div().h(px(1.0)).my(px(6.0)).bg(rgb(DIVIDER)).flex_shrink_0();

        let autostart_row = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_1()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        Label::new("开机自启")
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(TEXT)),
                    )
                    .child(
                        Label::new("登录 Windows 后自动启动并在任务栏显示电量")
                            .text_size(px(11.0))
                            .text_color(rgb(MUTED)),
                    ),
            )
            .child(
                Switch::new("autostart")
                    .checked(self.autostart)
                    .on_click(cx.listener(|this, checked: &bool, _window, cx| {
                        match autostart::set_enabled(*checked) {
                            Ok(()) => {
                                this.autostart = autostart::is_enabled();
                                this.error = None;
                            }
                            Err(err) => {
                                this.error = Some(format!("设置失败：{err}"));
                            }
                        }
                        cx.notify();
                    })),
            );

        let card = div()
            .id("settings-card")
            .w(px(CARD_W))
            .h(px(CARD_H))
            .flex()
            .flex_col()
            .px(px(16.0))
            .pt(px(10.0))
            .pb(px(10.0))
            .bg(rgb(CARD_BG))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(13.0))
            .shadow_md()
            .overflow_hidden()
            .child(header)
            .child(divider)
            .child(autostart_row)
            .when_some(self.error.clone(), |el, err| {
                el.child(
                    Label::new(err)
                        .text_size(px(11.0))
                        .text_color(rgb(RED)),
                )
            });

        div()
            .id("settings-root")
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

pub fn show_settings_above_tray(window: &mut Window, cx: &mut App, anchor: Option<[f32; 4]>) {
    show_window_above_tray(window, cx, anchor, SETTINGS_W, SETTINGS_H);
}
