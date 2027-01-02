// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

//! Publishes the battery state as a JSON file Smooth can show as a custom
//! "AI limits" source on its bar. Smooth watches the file and re-reads it as
//! soon as it changes, so the ring and percentage stay live.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::json;

use crate::state::{SharedState, Snapshot};

const SOURCE_NAME: &str = "DJI Mic Mini";
const SOURCE_MAKER: &str = "DJI Mic";

/// `%LOCALAPPDATA%\DjiMicMiniGpuiTray\smooth.json`, or next to the exe when
/// LOCALAPPDATA is unavailable.
pub fn source_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("."))
        });
    base.join("DjiMicMiniGpuiTray").join("smooth.json")
}

/// Smooth's `own()` treats `used / of` as the consumed share; its "left"
/// display mode then shows the remaining percentage, so `used` is the number
/// of drained levels out of 6.
pub fn render(snap: &Snapshot) -> String {
    let Some(tx) = snap.tx.as_ref().filter(|_| snap.online) else {
        return json!({ "accounts": [] }).to_string();
    };
    let level = tx.level();
    let used = 6u8.saturating_sub(level);
    let label = if tx.charging {
        format!("TX{} 充电中", tx.unit)
    } else {
        format!("TX{}", tx.unit)
    };
    json!({
        "name": SOURCE_NAME,
        "maker": SOURCE_MAKER,
        "windows": [
            { "label": label, "used": used, "of": 6 }
        ]
    })
    .to_string()
}

fn write_atomic(path: &PathBuf, body: &str) {
    let Some(dir) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, body).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

pub fn spawn(shared: Arc<SharedState>) {
    thread::Builder::new()
        .name("dji-smooth".into())
        .spawn(move || {
            let path = source_path();
            let mut last: Option<String> = None;
            loop {
                let body = render(&shared.snapshot());
                if last.as_deref() != Some(body.as_str()) {
                    write_atomic(&path, &body);
                    last = Some(body);
                }
                thread::sleep(Duration::from_millis(250));
            }
        })
        .expect("spawn smooth thread");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::winusb::TxInfo;

    fn snap(gauge: u8, charging: bool) -> Snapshot {
        let state = SharedState::new();
        state.set_status(vec![TxInfo {
            unit: 1,
            gauge,
            charging,
        }]);
        state.snapshot()
    }

    #[test]
    fn reports_drained_levels_out_of_six() {
        let v: serde_json::Value = serde_json::from_str(&render(&snap(2, false))).unwrap();
        let w = &v["windows"][0];
        assert_eq!(v["name"], SOURCE_NAME);
        assert_eq!(w["label"], "TX1");
        assert_eq!(w["used"], 1);
        assert_eq!(w["of"], 6);
    }

    #[test]
    fn marks_charging_and_empty_battery() {
        let v: serde_json::Value = serde_json::from_str(&render(&snap(7, true))).unwrap();
        let w = &v["windows"][0];
        assert_eq!(w["label"], "TX1 充电中");
        assert_eq!(w["used"], 6);
        let empty: serde_json::Value = serde_json::from_str(&render(&Snapshot {
            online: false,
            tx: None,
            status: String::new(),
            status_kind: crate::state::StatusKind::Error,
            updated: None,
        }))
        .unwrap();
        assert_eq!(empty["accounts"], serde_json::json!([]));
    }
}
