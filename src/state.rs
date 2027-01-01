use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::winusb::TxInfo;

/// A status frame older than this means the receiver is no longer reporting.
const FRESH_FOR: Duration = Duration::from_secs(6);

/// Boundaries between the 7 firmware gauge steps, from full to empty.
/// Step `k` covers `(BOUNDS[k], BOUNDS[k - 1]]`; the anchors are the original
/// project's 100/85/70/55/40/20/5 estimates.
const BOUNDS: [f32; 8] = [100.0, 92.5, 77.5, 62.5, 47.5, 30.0, 12.5, 0.0];
const ANCHORS: [f32; 8] = [0.0, 100.0, 85.0, 70.0, 55.0, 40.0, 20.0, 5.0];

/// Time the battery usually takes to cross one gauge step. The firmware only
/// reports 3 bits (7 steps), so within a step the percentage is interpolated
/// over time; observed step intervals replace these defaults at runtime.
const DEFAULT_CHARGE_DWELL: Duration = Duration::from_secs(15 * 60);
const DEFAULT_DISCHARGE_DWELL: Duration = Duration::from_secs(90 * 60);
const MIN_DWELL: Duration = Duration::from_secs(120);
const MAX_DWELL: Duration = Duration::from_secs(300 * 60);

struct Estimate {
    gauge: u8,
    percent: f32,
    charging: bool,
    last_tick: Instant,
    last_change: Instant,
    charge_dwell: Option<Duration>,
    discharge_dwell: Option<Duration>,
}

fn band(gauge: u8) -> (f32, f32) {
    let g = gauge.clamp(1, 7) as usize;
    (BOUNDS[g - 1], BOUNDS[g])
}

fn ewma(previous: Option<Duration>, sample: Duration) -> Duration {
    match previous {
        Some(p) => Duration::from_secs_f32(0.5 * p.as_secs_f32() + 0.5 * sample.as_secs_f32()),
        None => sample,
    }
}

impl Estimate {
    fn new(gauge: u8, charging: bool, now: Instant) -> Self {
        let g = gauge.clamp(1, 7);
        Self {
            gauge: g,
            percent: ANCHORS[g as usize],
            charging,
            last_tick: now,
            last_change: now,
            charge_dwell: None,
            discharge_dwell: None,
        }
    }

    fn on_gauge(&mut self, gauge: u8, charging: bool, now: Instant) {
        let old = self.gauge;
        let g = gauge.clamp(1, 7);
        if g == old {
            self.charging = charging;
            self.tick(now);
            return;
        }
        // Consecutive transitions in the same direction teach the model how
        // long one step lasts on this device.
        let interval = now.saturating_duration_since(self.last_change);
        if interval >= MIN_DWELL && interval <= MAX_DWELL {
            if charging && g < old {
                self.charge_dwell = Some(ewma(self.charge_dwell, interval));
            } else if !charging && g > old {
                self.discharge_dwell = Some(ewma(self.discharge_dwell, interval));
            }
        }
        // The battery just crossed the boundary between the two steps.
        let boundary = BOUNDS[old.min(g) as usize];
        let (upper, lower) = band(g);
        self.percent = boundary.clamp(lower, upper);
        self.gauge = g;
        self.charging = charging;
        self.last_change = now;
        self.last_tick = now;
    }

    fn tick(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last_tick);
        self.last_tick = now;
        if dt.is_zero() {
            return;
        }
        let (upper, lower) = band(self.gauge);
        let dwell = if self.charging {
            self.charge_dwell.unwrap_or(DEFAULT_CHARGE_DWELL)
        } else {
            self.discharge_dwell.unwrap_or(DEFAULT_DISCHARGE_DWELL)
        };
        let span = (upper - lower).max(0.1);
        let step = span / dwell.as_secs_f32() * dt.as_secs_f32();
        if self.charging {
            self.percent = (self.percent + step).min(upper);
        } else {
            self.percent = (self.percent - step).max(lower);
        }
    }

    fn rounded(&self) -> u8 {
        self.percent.round().clamp(0.0, 100.0) as u8
    }
}

struct Inner {
    tx: Option<TxInfo>,
    estimate: Option<Estimate>,
    last_frame: Option<Instant>,
    last_clock: Option<(u16, u16, u16)>,
    message: String,
    tray_rect: Option<[f32; 4]>,
    widget_rect: Option<[f32; 4]>,
}

pub struct SharedState {
    inner: Mutex<Inner>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StatusKind {
    Online,
    Stale,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub online: bool,
    /// Raw device reading: 7-step gauge and charging bit.
    pub tx: Option<TxInfo>,
    /// Smoothed 1%-resolution estimate derived from the gauge and dwell time.
    pub percent_est: Option<u8>,
    pub status: String,
    pub status_kind: StatusKind,
    pub updated: Option<(u16, u16, u16)>,
}

fn local_clock() -> (u16, u16, u16) {
    unsafe {
        let mut st: windows_sys::Win32::Foundation::SYSTEMTIME = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st);
        (st.wHour, st.wMinute, st.wSecond)
    }
}

impl SharedState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                tx: None,
                estimate: None,
                last_frame: None,
                last_clock: None,
                message: "正在连接…".into(),
                tray_rect: None,
                widget_rect: None,
            }),
        }
    }

    pub fn set_status(&self, mut txs: Vec<TxInfo>) {
        let tx = if let Some(pos) = txs.iter().position(|t| t.unit == 1) {
            Some(txs.remove(pos))
        } else {
            txs.into_iter().next()
        };
        let now = Instant::now();
        let mut inner = self.inner.lock().unwrap();
        match &tx {
            Some(t) => match &mut inner.estimate {
                Some(est) => est.on_gauge(t.gauge, t.charging, now),
                None => inner.estimate = Some(Estimate::new(t.gauge, t.charging, now)),
            },
            None => inner.estimate = None,
        }
        inner.tx = tx;
        inner.last_frame = Some(now);
        inner.last_clock = Some(local_clock());
        inner.message.clear();
    }

    pub fn set_message(&self, msg: impl Into<String>) {
        self.inner.lock().unwrap().message = msg.into();
    }

    pub fn set_tray_rect(&self, rect: Option<[f32; 4]>) {
        self.inner.lock().unwrap().tray_rect = rect;
    }

    pub fn tray_rect(&self) -> Option<[f32; 4]> {
        self.inner.lock().unwrap().tray_rect
    }

    pub fn set_widget_rect(&self, rect: Option<[f32; 4]>) {
        self.inner.lock().unwrap().widget_rect = rect;
    }

    pub fn widget_rect(&self) -> Option<[f32; 4]> {
        self.inner.lock().unwrap().widget_rect
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut inner = self.inner.lock().unwrap();
        let now = Instant::now();
        if let Some(est) = inner.estimate.as_mut() {
            est.tick(now);
        }
        let age = inner.last_frame.map(|t| now.saturating_duration_since(t));
        let online = age.is_some_and(|a| a < FRESH_FOR);
        let (status, status_kind) = if online {
            ("已连接".to_string(), StatusKind::Online)
        } else if let Some(age) = age {
            (format!("无状态帧 {}s", age.as_secs()), StatusKind::Stale)
        } else {
            (inner.message.clone(), StatusKind::Error)
        };
        Snapshot {
            online,
            tx: if online { inner.tx.clone() } else { None },
            percent_est: if online {
                inner.estimate.as_ref().map(Estimate::rounded)
            } else {
                None
            },
            status,
            status_kind,
            updated: inner.last_clock,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Debug)]
#[serde(rename_all = "lowercase")]
pub enum IconStyle {
    /// Coloured badge carrying the battery percentage as digits.
    #[default]
    Digits,
    /// Battery drawing with a proportional fill.
    Battery,
}

impl IconStyle {
    pub fn toggled(self) -> Self {
        match self {
            IconStyle::Digits => IconStyle::Battery,
            IconStyle::Battery => IconStyle::Digits,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Default, Debug)]
pub struct UiState {
    #[serde(default)]
    pub icon_style: IconStyle,
}

pub fn state_file() -> PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    dir.join("tray_state.json")
}

pub fn load_ui(path: &Path) -> UiState {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_ui(path: &Path, ui: &UiState) {
    if let Ok(json) = serde_json::to_string_pretty(ui) {
        let _ = std::fs::write(path, json);
    }
}

pub type SharedUi = Arc<Mutex<UiState>>;

#[cfg(test)]
mod tests {
    use super::*;

    fn tx(gauge: u8, charging: bool) -> TxInfo {
        TxInfo {
            unit: 1,
            gauge,
            percent: None,
            charging,
        }
    }

    #[test]
    fn estimate_decays_within_the_discharge_step() {
        let t0 = Instant::now();
        let mut est = Estimate::new(2, false, t0);
        assert_eq!(est.rounded(), 85);
        // Step 2 spans 92.5..77.5 over a 90 minute discharge dwell.
        est.tick(t0 + Duration::from_secs(30 * 60));
        assert_eq!(est.rounded(), 80);
        est.tick(t0 + Duration::from_secs(300 * 60));
        assert_eq!(est.rounded(), 78);
    }

    #[test]
    fn estimate_rises_within_the_charge_step() {
        let t0 = Instant::now();
        let mut est = Estimate::new(2, true, t0);
        est.percent = 77.5;
        // 15 minute charge dwell: half the step after 7.5 minutes.
        est.tick(t0 + Duration::from_secs(450));
        assert_eq!(est.rounded(), 85);
    }

    #[test]
    fn gauge_changes_snap_to_the_step_boundary() {
        let t0 = Instant::now();
        let mut est = Estimate::new(2, false, t0);
        est.on_gauge(3, false, t0 + Duration::from_secs(600));
        assert_eq!(est.percent, 77.5);
        est.on_gauge(2, true, t0 + Duration::from_secs(1200));
        assert_eq!(est.percent, 77.5);
        assert_eq!(est.gauge, 2);
    }

    #[test]
    fn snapshot_exposes_smoothed_percent() {
        let state = SharedState::new();
        state.set_status(vec![tx(2, false)]);
        let snap = state.snapshot();
        assert!(snap.online);
        assert_eq!(snap.tx.as_ref().unwrap().gauge, 2);
        assert_eq!(snap.percent_est, Some(85));
    }
}
