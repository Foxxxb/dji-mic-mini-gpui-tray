// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::winusb::TxInfo;

/// A status frame older than this means the receiver is no longer reporting.
const FRESH_FOR: std::time::Duration = std::time::Duration::from_secs(6);

struct Inner {
    tx: Option<TxInfo>,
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
    pub status: String,
    pub status_kind: StatusKind,
    pub updated: Option<(u16, u16, u16)>,
}

pub(crate) fn local_clock() -> (u16, u16, u16) {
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
        let inner = self.inner.lock().unwrap();
        let now = Instant::now();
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
            status,
            status_kind,
            updated: inner.last_clock,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, Debug)]
#[serde(rename_all = "lowercase")]
pub enum IconStyle {
    /// Coloured badge carrying the battery level (`2/7`) as digits.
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
            charging,
        }
    }

    #[test]
    fn snapshot_exposes_raw_gauge() {
        let state = SharedState::new();
        state.set_status(vec![tx(2, false)]);
        let snap = state.snapshot();
        assert!(snap.online);
        assert_eq!(snap.tx.as_ref().unwrap().gauge, 2);
        assert!(!snap.tx.as_ref().unwrap().charging);
    }
}
