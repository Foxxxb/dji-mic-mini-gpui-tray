//! Battery badge embedded directly in the Windows taskbar, Argus-style.
//!
//! The badge is a layered child window of the primary taskbar
//! (`Shell_TrayWnd`) living on its own thread with its own message loop. Its
//! pixels are composed into premultiplied BGRA and presented with
//! `UpdateLayeredWindow`, so it sits on the taskbar strip itself rather than
//! floating over the desktop. UI Automation and the taskbar's child windows
//! tell where the shell's buttons, the notification area and other taskbar
//! widgets lie; the badge takes a free gap between them and never overlaps
//! them. Left click toggles the GPUI panel, right click opens the tray menu.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use smol::channel::Sender;
use windows::Win32::Foundation::HWND as UiaHwnd;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest,
    IUIAutomationCondition, TreeScope_Descendants, UIA_BoundingRectanglePropertyId,
    UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
};
use windows::core::Interface;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CLIP_DEFAULT_PRECIS,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DeleteDC, DeleteObject,
    DIB_RGB_COLORS, DT_LEFT, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, DrawTextW, FW_SEMIBOLD,
    GetDC, GetTextExtentPoint32W, GetWindowRgnBox, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW,
    GW_CHILD, GW_HWNDNEXT, GWL_STYLE, GetClassNameW, GetWindow, GetWindowLongW, GetWindowRect,
    GetWindowThreadProcessId, HWND_TOP, IDC_ARROW, IsWindow, IsWindowVisible, LoadCursorW, MSG,
    PM_REMOVE, PeekMessageW, RegisterClassW, SW_HIDE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, TranslateMessage, ULW_ALPHA,
    UpdateLayeredWindow, WNDCLASSW, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONDOWN,
    WM_RBUTTONUP, WS_CHILD, WS_CLIPSIBLINGS, WS_EX_LAYERED, WS_EX_NOPARENTNOTIFY, WS_VISIBLE,
};

use crate::state::SharedState;
use crate::tray::AppEvent;

const CLASS_NAME: &str = "DjiMicBatteryWidget";
const WM_MOUSELEAVE: u32 = 0x02A3;

static EVENTS: OnceLock<Sender<AppEvent>> = OnceLock::new();
static MENU_REQUEST: OnceLock<Arc<AtomicBool>> = OnceLock::new();

thread_local! {
    static HOVER: Cell<bool> = const { Cell::new(false) };
}

pub fn spawn(shared: Arc<SharedState>, events: Sender<AppEvent>, menu_requested: Arc<AtomicBool>) {
    let _ = EVENTS.set(events);
    let _ = MENU_REQUEST.set(menu_requested);
    thread::Builder::new()
        .name("dji-taskbar".into())
        .spawn(move || run(shared))
        .expect("spawn taskbar thread");
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn run(shared: Arc<SharedState>) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let class_w = wide(CLASS_NAME);
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_w.as_ptr(),
        };
        RegisterClassW(&wc);
    }

    let (uia_req, uia_res) = spawn_uia_worker();
    let mut widget = TaskbarWidget::default();
    let mut light = ThemeProbe::default();

    loop {
        unsafe {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        widget.tick(&shared, &uia_req, &uia_res, &mut light, &class_w);
        thread::sleep(Duration::from_millis(80));
    }
}

/// UI Automation is queried from a thread of its own: the taskbar is the
/// parent of our widget window, so walking it from this thread would wait on
/// this very thread's message loop and time out.
fn spawn_uia_worker() -> (
    std::sync::mpsc::Sender<(isize, [i32; 4])>,
    std::sync::mpsc::Receiver<Vec<(i32, i32)>>,
) {
    let (req_tx, req_rx) = std::sync::mpsc::channel::<(isize, [i32; 4])>();
    let (res_tx, res_rx) = std::sync::mpsc::channel::<Vec<(i32, i32)>>();
    thread::Builder::new()
        .name("dji-uia".into())
        .spawn(move || {
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            let mut uia: Option<Uia> = None;
            while let Ok((host, bar)) = req_rx.recv() {
                let (mut host, mut bar) = (host, bar);
                while let Ok((h, b)) = req_rx.try_recv() {
                    host = h;
                    bar = b;
                }
                if uia.is_none() {
                    uia = Uia::new();
                }
                let spans = uia
                    .as_ref()
                    .map(|u| u.button_spans(host as HWND, bar))
                    .unwrap_or_default();
                if res_tx.send(spans).is_err() {
                    break;
                }
            }
        })
        .expect("spawn uia thread");
    (req_tx, res_rx)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            HOVER.with(|hover| {
                if !hover.get() {
                    hover.set(true);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        TrackMouseEvent(&mut track);
                    }
                }
            });
            0
        }
        WM_MOUSELEAVE => {
            HOVER.with(|hover| hover.set(false));
            0
        }
        WM_LBUTTONDOWN => {
            unsafe { SetCapture(hwnd) };
            if let Some(events) = EVENTS.get() {
                let _ = events.try_send(AppEvent::TogglePanel);
            }
            0
        }
        WM_LBUTTONUP => {
            unsafe { ReleaseCapture() };
            0
        }
        WM_RBUTTONDOWN => 0,
        WM_RBUTTONUP => {
            if let Some(flag) = MENU_REQUEST.get() {
                flag.store(true, Ordering::Relaxed);
            }
            0
        }
        WM_ERASEBKGND => 1,
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[derive(Default)]
struct ThemeProbe {
    light: bool,
    checked: Option<Instant>,
}

impl ThemeProbe {
    fn light(&mut self) -> bool {
        if self.checked.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            self.checked = Some(Instant::now());
            self.light = windows_registry::CURRENT_USER
                .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
                .and_then(|key| key.get_u32("SystemUsesLightTheme"))
                .map(|v| v != 0)
                .unwrap_or(false);
        }
        self.light
    }
}

#[derive(Default)]
struct TaskbarWidget {
    host: HWND,
    hwnd: HWND,
    surface: Surface,
    placed: Option<(i32, i32, i32, i32)>,
    shown: bool,
    last_sig: Option<DrawSig>,
    spans: Vec<(i32, i32)>,
    spans_at: Option<Instant>,
    last_bar: [i32; 4],
    uia_spans: Vec<(i32, i32)>,
}

impl TaskbarWidget {
    fn tick(
        &mut self,
        shared: &SharedState,
        uia_req: &std::sync::mpsc::Sender<(isize, [i32; 4])>,
        uia_res: &std::sync::mpsc::Receiver<Vec<(i32, i32)>>,
        theme: &mut ThemeProbe,
        class_w: &[u16],
    ) {
        while let Ok(spans) = uia_res.try_recv() {
            self.uia_spans = spans;
        }
        if self.host.is_null() || unsafe { IsWindow(self.host) } == 0 {
            self.detach();
            let host = unsafe { FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) };
            if host.is_null() {
                return;
            }
            self.host = host;
            self.spans.clear();
            self.spans_at = None;
        }
        if self.hwnd.is_null() && !self.attach(class_w) {
            return;
        }
        let Some(bar) = taskbar_visible_rect(self.host) else {
            self.detach();
            return;
        };
        if unsafe { IsWindowVisible(self.host) } == 0 {
            self.hide(shared);
            return;
        }
        let scale = (unsafe { GetDpiForWindow(self.host) }.max(96)) as f32 / 96.0;
        let snap = shared.snapshot();
        let hover = HOVER.with(|h| h.get());
        let light = theme.light();
        let sig = DrawSig {
            online: snap.online,
            percent: snap.percent_est.or_else(|| snap.tx.as_ref().and_then(|t| t.percent)),
            gauge: snap.tx.as_ref().map(|t| t.gauge),
            charging: snap.tx.as_ref().is_some_and(|t| t.charging),
            hover,
            light,
            scale_milli: (scale * 1000.0).round() as u32,
        };

        let refresh_spans = self.spans_at.is_none_or(|t| t.elapsed() > Duration::from_millis(1200))
            || self.last_bar != bar;
        if refresh_spans {
            self.spans = occupied_spans(self.host, bar);
            self.spans.extend_from_slice(&self.uia_spans);
            let _ = uia_req.send((self.host as isize, bar));
            self.spans_at = Some(Instant::now());
            self.last_bar = bar;
        }

        let (w, h) = widget_size(&sig, scale);
        let margin = (4.0 * scale).round() as i32;
        let gaps = free_gaps(bar, &self.spans, margin);
        let placement = gaps
            .into_iter()
            .rev()
            .find_map(|(a, b)| {
                let start = a + margin;
                let end = b - margin;
                (end - start >= w).then_some((end - w, bar[1] + ((bar[3] - bar[1]) - h) / 2))
            });

        let Some((x_screen, y_screen)) = placement else {
            self.hide(shared);
            return;
        };

        let (origin_x, origin_y) = taskbar_client_origin(self.host);
        let x = x_screen - origin_x;
        let y = y_screen - origin_y;
        let placed = (x, y, w, h);
        let moved = self.placed != Some(placed);
        let changed = moved || !self.shown || self.last_sig.as_ref() != Some(&sig);
        if changed {
            let image = render_widget(&sig, w, h, scale);
            let at = (moved || !self.shown).then_some(POINT { x, y });
            if self.surface.present(self.hwnd, &image, w, h, at) {
                self.last_sig = Some(sig);
                self.placed = Some(placed);
            }
        }
        if moved || !self.shown {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            self.shown = true;
        } else if unsafe { GetWindow(self.host, GW_CHILD) } != self.hwnd {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
        shared.set_widget_rect(Some([
            x_screen as f32,
            y_screen as f32,
            (x_screen + w) as f32,
            (y_screen + h) as f32,
        ]));
    }

    fn attach(&mut self, class_w: &[u16]) -> bool {
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_NOPARENTNOTIFY,
                class_w.as_ptr(),
                class_w.as_ptr(),
                WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                1,
                1,
                self.host,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if hwnd.is_null() {
            return false;
        }
        untie_input(self.host);
        self.hwnd = hwnd;
        self.placed = None;
        self.last_sig = None;
        self.shown = false;
        true
    }

    fn hide(&mut self, shared: &SharedState) {
        if !self.hwnd.is_null() && self.shown {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
        self.shown = false;
        self.placed = None;
        shared.set_widget_rect(None);
    }

    fn detach(&mut self) {
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
        self.hwnd = null_mut();
        self.host = null_mut();
        self.surface.release();
        self.placed = None;
        self.last_sig = None;
        self.shown = false;
        self.spans.clear();
        self.spans_at = None;
    }
}

/// Keeps this thread's input queue separate from the taskbar's after making a
/// child window of another thread's window.
fn untie_input(host: HWND) {
    unsafe {
        let ours = GetCurrentThreadId();
        let theirs = GetWindowThreadProcessId(host, null_mut());
        if theirs != 0 && theirs != ours {
            AttachThreadInput(ours, theirs, 0);
        }
    }
}

fn taskbar_visible_rect(host: HWND) -> Option<[i32; 4]> {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(host, &mut rect) } == 0 || rect.right <= rect.left {
        return None;
    }
    let mut region = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let kind = unsafe { GetWindowRgnBox(host, &mut region) };
    // RGN_ERROR == 0
    if kind != 0 && region.right > region.left && region.bottom > region.top {
        Some([
            rect.left.max(rect.left + region.left),
            rect.top.max(rect.top + region.top),
            rect.right.min(rect.left + region.right),
            rect.bottom.min(rect.top + region.bottom),
        ])
    } else {
        Some([rect.left, rect.top, rect.right, rect.bottom])
    }
}

fn taskbar_client_origin(host: HWND) -> (i32, i32) {
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        windows_sys::Win32::Graphics::Gdi::ClientToScreen(host, &mut point);
    }
    (point.x, point.y)
}

fn free_gaps(bar: [i32; 4], spans: &[(i32, i32)], margin: i32) -> Vec<(i32, i32)> {
    let mut clipped: Vec<(i32, i32)> = spans
        .iter()
        .filter_map(|&(a, b)| {
            let a = a.max(bar[0]);
            let b = b.min(bar[2]);
            (b > a).then_some((a, b))
        })
        .collect();
    clipped.sort_unstable();
    let mut merged: Vec<(i32, i32)> = Vec::new();
    for (a, b) in clipped {
        if let Some(last) = merged.last_mut() {
            if a <= last.1 {
                last.1 = last.1.max(b);
                continue;
            }
        }
        merged.push((a, b));
    }
    let mut gaps = Vec::new();
    let mut cursor = bar[0] + margin;
    let end = bar[2] - margin;
    for (a, b) in merged {
        if a > cursor {
            gaps.push((cursor, a.min(end)));
        }
        cursor = cursor.max(b);
    }
    if cursor < end {
        gaps.push((cursor, end));
    }
    gaps
}

fn occupied_spans(host: HWND, bar: [i32; 4]) -> Vec<(i32, i32)> {
    let mut spans = Vec::new();
    unsafe {
        let mut child = GetWindow(host, GW_CHILD);
        while !child.is_null() {
            let mut name = [0u16; 128];
            let len = GetClassNameW(child, name.as_mut_ptr(), name.len() as i32);
            let class = String::from_utf16_lossy(&name[..len.max(0) as usize]);
            let visible = (GetWindowLongW(child, GWL_STYLE) as u32 & WS_VISIBLE) != 0;
            if visible && !is_shell_class(&class) {
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                if GetWindowRect(child, &mut rect) != 0
                    && rect.right > rect.left
                    && rect.bottom > bar[1]
                    && rect.top < bar[3]
                {
                    spans.push((rect.left, rect.right));
                }
            }
            child = GetWindow(child, GW_HWNDNEXT);
        }
    }
    spans
}

fn is_shell_class(class: &str) -> bool {
    matches!(
        class,
        CLASS_NAME
            | "Windows.UI.Composition.DesktopWindowContentBridge"
            | "Windows.UI.Core.CoreWindow"
            | "Start"
            | "TrayDummySearchControl"
            | "TrayNotifyWnd"
            | "ReBarWindow32"
            | "WorkerW"
            | "MSTaskSwWClass"
            | "MSTaskListWClass"
    )
}

/// Minimal UI Automation reader: the taskbar's buttons (start, search, task
/// view, app buttons, widgets/weather, notification-area buttons, clock)
/// bound the free gaps the badge may take.
struct Uia {
    automation: IUIAutomation,
    any: IUIAutomationCondition,
    cache: IUIAutomationCacheRequest,
}

impl Uia {
    fn new() -> Option<Self> {
        unsafe {
            let automation: IUIAutomation = match CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) {
                Ok(a) => a,
                Err(_) => {
                    return None;
                }
            };
            if let Ok(bounded) = automation.cast::<IUIAutomation2>() {
                let _ = bounded.SetConnectionTimeout(3000);
                let _ = bounded.SetTransactionTimeout(3000);
            }
            let any = automation.CreateTrueCondition().ok()?;
            let cache = automation.CreateCacheRequest().ok()?;
            cache.AddProperty(UIA_ControlTypePropertyId).ok()?;
            cache.AddProperty(UIA_BoundingRectanglePropertyId).ok()?;
            Some(Self { automation, any, cache })
        }
    }

    fn button_spans(&self, host: HWND, bar: [i32; 4]) -> Vec<(i32, i32)> {
        let mut spans = Vec::new();
        unsafe {
            let root = match self.automation.ElementFromHandle(UiaHwnd(host)) {
                Ok(r) => r,
                Err(_) => {
                    return spans;
                }
            };
            let all = match root.FindAllBuildCache(TreeScope_Descendants, &self.any, &self.cache) {
                Ok(a) => a,
                Err(_) => {
                    return spans;
                }
            };
            let count = all.Length().unwrap_or(0);
            for index in 0..count {
                let Ok(element) = all.GetElement(index) else {
                    continue;
                };
                let Ok(kind) = element.CachedControlType() else {
                    continue;
                };
                if kind != UIA_ButtonControlTypeId {
                    continue;
                }
                let Ok(rect) = element.CachedBoundingRectangle() else {
                    continue;
                };
                if rect.right <= rect.left
                    || rect.bottom <= rect.top
                    || rect.bottom <= bar[1]
                    || rect.top >= bar[3]
                {
                    continue;
                }
                spans.push((rect.left, rect.right));
            }
        }
        spans
    }
}

struct Surface {
    dc: HDC,
    bitmap: *mut c_void,
    old: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
}

impl Default for Surface {
    fn default() -> Self {
        Self {
            dc: null_mut(),
            bitmap: null_mut(),
            old: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
        }
    }
}

impl Surface {
    fn release(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.bitmap.is_null() {
                    SelectObject(self.dc, self.old);
                    DeleteObject(self.bitmap);
                }
                DeleteDC(self.dc);
            }
        }
        self.dc = null_mut();
        self.bitmap = null_mut();
        self.old = null_mut();
        self.bits = null_mut();
        self.width = 0;
        self.height = 0;
    }

    /// Presents premultiplied BGRA `image` on the layered window, optionally
    /// moving it to `at` (parent client coordinates).
    fn present(&mut self, window: HWND, image: &[u8], width: i32, height: i32, at: Option<POINT>) -> bool {
        if width <= 0 || height <= 0 || image.len() != (width * height * 4) as usize {
            return false;
        }
        unsafe {
            if self.dc.is_null() || self.bits.is_null() || self.width != width || self.height != height {
                self.release();
                let memory = CreateCompatibleDC(null_mut());
                if memory.is_null() {
                    return false;
                }
                let mut info: BITMAPINFO = std::mem::zeroed();
                info.bmiHeader = BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                };
                let mut bits: *mut c_void = null_mut();
                let bitmap = CreateDIBSection(memory, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                if bitmap.is_null() || bits.is_null() {
                    DeleteDC(memory);
                    return false;
                }
                let old = SelectObject(memory, bitmap);
                self.dc = memory;
                self.bitmap = bitmap;
                self.old = old;
                self.bits = bits as *mut u8;
                self.width = width;
                self.height = height;
            }
            std::ptr::copy_nonoverlapping(image.as_ptr(), self.bits, image.len());
            let size = SIZE { cx: width, cy: height };
            let origin = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let screen = GetDC(null_mut());
            let shown = UpdateLayeredWindow(
                window,
                screen,
                at.as_ref().map_or(std::ptr::null(), |p| p as *const POINT),
                &size,
                self.dc,
                &origin,
                0,
                &blend,
                ULW_ALPHA,
            ) != 0;
            ReleaseDC(null_mut(), screen);
            shown
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone, PartialEq, Eq)]
struct DrawSig {
    online: bool,
    percent: Option<u8>,
    gauge: Option<u8>,
    charging: bool,
    hover: bool,
    light: bool,
    scale_milli: u32,
}

struct Metrics {
    width: i32,
    height: i32,
    pad: i32,
    icon_w: i32,
    icon_h: i32,
    gap: i32,
    font_px: i32,
    text: String,
}

fn label_text(sig: &DrawSig) -> String {
    match (sig.online, sig.percent) {
        (true, Some(p)) => format!("{p}%"),
        _ => "--%".to_string(),
    }
}

fn metrics(sig: &DrawSig, scale: f32) -> Metrics {
    let height = (32.0 * scale).round().max(16.0) as i32;
    let pad = (7.0 * scale).round().max(3.0) as i32;
    let icon_w = (21.0 * scale).round().max(12.0) as i32;
    let icon_h = (11.0 * scale).round().max(6.0) as i32;
    let gap = (5.0 * scale).round().max(2.0) as i32;
    let font_px = (13.0 * scale).round().max(9.0) as i32;
    let text = label_text(sig);
    let text_w = measure_text(&text, font_px);
    Metrics {
        width: pad + icon_w + gap + text_w + pad,
        height,
        pad,
        icon_w,
        icon_h,
        gap,
        font_px,
        text,
    }
}

fn widget_size(sig: &DrawSig, scale: f32) -> (i32, i32) {
    let m = metrics(sig, scale);
    (m.width, m.height)
}

fn render_widget(sig: &DrawSig, width: i32, height: i32, scale: f32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let mut buf = vec![0u8; w * h * 4];
    let m = metrics(sig, scale);

    let ink: [u8; 3] = if sig.light { [0x1a, 0x1a, 0x1a] } else { [0xff, 0xff, 0xff] };
    let hover_rgb: [u8; 3] = if sig.light { [0x00, 0x00, 0x00] } else { [0xff, 0xff, 0xff] };
    // Any non-zero alpha keeps the whole pill hit-testable on a layered window;
    // the fill deepens under the pointer like a taskbar button.
    let pill_alpha = if sig.hover {
        if sig.light { 0.08 } else { 0.12 }
    } else if sig.light {
        0.035
    } else {
        0.04
    };

    let normal_fill: [u8; 3] = if sig.light { [0x4f, 0x8a, 0x10] } else { [0xa3, 0xd6, 0x5c] };
    let charge_color: [u8; 3] = if sig.light { [0x1f, 0x9d, 0x55] } else { [0x4f, 0xd1, 0x8b] };
    let low_color: [u8; 3] = if sig.light { [0xc4, 0x2b, 0x1c] } else { [0xff, 0x6b, 0x6b] };
    let medium_color: [u8; 3] = if sig.light { [0xc2, 0x7a, 0x00] } else { [0xf4, 0xb4, 0x46] };

    let low = sig.online && (sig.gauge.is_some_and(|g| g >= 6) || sig.percent.is_some_and(|p| p <= 15));
    let medium = sig.online
        && !low
        && (sig.gauge == Some(5) || sig.percent.is_some_and(|p| p <= 35));

    let accent = if !sig.online {
        ink
    } else if sig.charging {
        charge_color
    } else if low {
        low_color
    } else if medium {
        medium_color
    } else {
        normal_fill
    };
    let accent_alpha = if sig.online { 1.0 } else { 0.55 };
    let text_rgb = if !sig.online {
        ink
    } else if low {
        low_color
    } else {
        ink
    };
    let text_alpha = if sig.online { 1.0 } else { 0.6 };

    fill_round_rect(
        &mut buf,
        w,
        h,
        0.0,
        0.0,
        width as f32,
        height as f32,
        6.0 * scale,
        hover_rgb,
        pill_alpha,
    );

    // Battery glyph
    let ix = m.pad as f32;
    let iy = ((height - m.icon_h) / 2) as f32;
    let iw = m.icon_w as f32;
    let ih = m.icon_h as f32;
    let outline = (1.5 * scale).max(1.0);
    let radius = (2.6 * scale).max(1.0);
    stroke_round_rect(&mut buf, w, h, ix, iy, ix + iw, iy + ih, radius, outline, ink, 0.9 * accent_alpha);
    // cap
    fill_round_rect(
        &mut buf,
        w,
        h,
        ix + iw + scale,
        iy + ih * 0.28,
        ix + iw + 3.0 * scale,
        iy + ih * 0.72,
        scale,
        ink,
        0.9 * accent_alpha,
    );
    let inset = outline + 1.6 * scale;
    let (tx0, ty0, tx1, ty1) = (ix + inset, iy + inset, ix + iw - inset, iy + ih - inset);
    fill_round_rect(&mut buf, w, h, tx0, ty0, tx1, ty1, scale, ink, 0.16);
    if sig.online {
        if let Some(gauge) = sig.gauge {
            let frac = ((8.0 - gauge as f32) / 7.0).clamp(0.0, 1.0);
            let fill_w = (tx1 - tx0) * frac;
            if fill_w >= 1.0 {
                let fx1 = tx0 + fill_w.max(2.0 * scale).min(tx1 - tx0);
                fill_round_rect(&mut buf, w, h, tx0, ty0, fx1, ty1, scale, accent, accent_alpha);
            }
        }
    }
    if sig.charging {
        let bolt = [
            (11.4, 0.6),
            (6.6, 6.4),
            (10.1, 6.4),
            (8.4, 11.0),
            (13.8, 4.9),
            (10.3, 4.9),
            (12.3, 0.6),
        ];
        let pts: Vec<(f32, f32)> = bolt
            .iter()
            .map(|&(x, y)| (ix + x * scale * (iw / (21.0 * scale)), iy + y * scale * (ih / (11.0 * scale))))
            .collect();
        let bolt_rgb = if sig.light { [0xff, 0xff, 0xff] } else { [0x0b, 0x1a, 0x10] };
        fill_polygon(&mut buf, w, h, &pts, bolt_rgb, 0.95);
    }

    // Text
    let mask = rasterize_text(&m.text, m.font_px);
    if mask.width > 0 {
        let ox = m.pad + m.icon_w + m.gap;
        let oy = (height - mask.height) / 2;
        blend_mask(&mut buf, w, h, ox, oy, &mask, text_rgb, text_alpha);
    }

    buf
}

fn blend(buf: &mut [u8], w: usize, h: usize, x: i32, y: i32, rgb: [u8; 3], alpha: f32) {
    if alpha <= 0.0 || x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return;
    }
    let idx = (y as usize * w + x as usize) * 4;
    let sa = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - sa;
    for (channel, value) in [(0usize, rgb[2]), (1, rgb[1]), (2, rgb[0])] {
        let src = value as f32 * sa;
        let dst = buf[idx + channel] as f32;
        buf[idx + channel] = (src + dst * inv).round().clamp(0.0, 255.0) as u8;
    }
    let da = buf[idx + 3] as f32;
    buf[idx + 3] = (sa * 255.0 + da * inv).round().clamp(0.0, 255.0) as u8;
}

fn sdf_round_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> f32 {
    let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let (hx, hy) = ((x1 - x0) * 0.5, (y1 - y0) * 0.5);
    let r = r.min(hx).min(hy).max(0.0);
    let dx = (x - cx).abs() - (hx - r);
    let dy = (y - cy).abs() - (hy - r);
    (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.max(dy).min(0.0) - r
}

fn fill_round_rect(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let min_x = (x0.floor() as i32 - 1).max(0);
    let min_y = (y0.floor() as i32 - 1).max(0);
    let max_x = (x1.ceil() as i32 + 1).min(w as i32 - 1);
    let max_y = (y1.ceil() as i32 + 1).min(h as i32 - 1);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = sdf_round_rect(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1, r);
            let coverage = (0.5 - d).clamp(0.0, 1.0);
            if coverage > 0.0 {
                blend(buf, w, h, x, y, rgb, alpha * coverage);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    r: f32,
    stroke: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let min_x = (x0.floor() as i32 - 1).max(0);
    let min_y = (y0.floor() as i32 - 1).max(0);
    let max_x = (x1.ceil() as i32 + 1).min(w as i32 - 1);
    let max_y = (y1.ceil() as i32 + 1).min(h as i32 - 1);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let d = sdf_round_rect(x as f32 + 0.5, y as f32 + 0.5, x0, y0, x1, y1, r);
            let outer = (0.5 - d).clamp(0.0, 1.0);
            let inner = (0.5 + d + stroke).clamp(0.0, 1.0);
            let coverage = outer.min(inner);
            if coverage > 0.0 {
                blend(buf, w, h, x, y, rgb, alpha * coverage);
            }
        }
    }
}

fn fill_polygon(buf: &mut [u8], w: usize, h: usize, pts: &[(f32, f32)], rgb: [u8; 3], alpha: f32) {
    let min_x = pts.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor() as i32 - 1;
    let max_x = pts.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil() as i32 + 1;
    let min_y = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor() as i32 - 1;
    let max_y = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil() as i32 + 1;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let mut hits = 0;
            for sy in [0.25f32, 0.75] {
                for sx in [0.25f32, 0.75] {
                    if point_in_polygon(x as f32 + sx, y as f32 + sy, pts) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                blend(buf, w, h, x, y, rgb, alpha * hits as f32 / 4.0);
            }
        }
    }
}

fn point_in_polygon(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

struct TextMask {
    width: i32,
    height: i32,
    cov: Vec<u8>,
}

fn create_font(px: i32) -> HFONT {
    let face = wide("Segoe UI");
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            FW_SEMIBOLD as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            OUT_DEFAULT_PRECIS as u32,
            CLIP_DEFAULT_PRECIS as u32,
            ANTIALIASED_QUALITY as u32,
            0,
            face.as_ptr(),
        )
    }
}

fn measure_text(text: &str, px: i32) -> i32 {
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return px * text.chars().count() as i32 / 2;
        }
        let font = create_font(px);
        let old = SelectObject(dc, font);
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(dc, units.as_ptr(), units.len() as i32, &mut size);
        SelectObject(dc, old);
        DeleteObject(font);
        DeleteDC(dc);
        size.cx.max(1)
    }
}

fn rasterize_text(text: &str, px: i32) -> TextMask {
    let text_w = measure_text(text, px);
    let width = text_w + 4;
    let height = px * 2;
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return TextMask {
                width: 0,
                height: 0,
                cov: Vec::new(),
            };
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(dc);
            return TextMask {
                width: 0,
                height: 0,
                cov: Vec::new(),
            };
        }
        let old = SelectObject(dc, bitmap);
        std::ptr::write_bytes(bits as *mut u8, 0, (width * height * 4) as usize);
        let font = create_font(px);
        let old_font = SelectObject(dc, font);
        SetBkMode(dc, TRANSPARENT as i32);
        SetBkColor(dc, 0);
        SetTextColor(dc, 0x00ff_ffff);
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        DrawTextW(
            dc,
            units.as_ptr(),
            units.len() as i32,
            &mut rect,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOCLIP,
        );
        let bytes = std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize);
        let mut cov = vec![0u8; (width * height) as usize];
        for (i, c) in cov.iter_mut().enumerate() {
            let b = bytes[i * 4];
            let g = bytes[i * 4 + 1];
            let r = bytes[i * 4 + 2];
            *c = r.max(g).max(b);
        }
        SelectObject(dc, old_font);
        DeleteObject(font);
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
        TextMask {
            width,
            height,
            cov,
        }
    }
}

fn blend_mask(
    buf: &mut [u8],
    w: usize,
    h: usize,
    ox: i32,
    oy: i32,
    mask: &TextMask,
    rgb: [u8; 3],
    alpha: f32,
) {
    for y in 0..mask.height {
        for x in 0..mask.width {
            let c = mask.cov[(y * mask.width + x) as usize];
            if c > 0 {
                blend(buf, w, h, ox + x, oy + y, rgb, alpha * c as f32 / 255.0);
            }
        }
    }
}
