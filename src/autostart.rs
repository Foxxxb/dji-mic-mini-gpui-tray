// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

//! Start-with-Windows support via the per-user Run registry key.

use windows_registry::CURRENT_USER;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "DjiMicMiniGpuiTray";

fn current_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\"", exe.display()))
}

pub fn is_enabled() -> bool {
    CURRENT_USER
        .open(RUN_KEY)
        .and_then(|key| key.get_string(VALUE_NAME))
        .is_ok()
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let key = CURRENT_USER.create(RUN_KEY).map_err(|e| e.to_string())?;
    if enabled {
        let command = current_command()?;
        key.set_string(VALUE_NAME, command).map_err(|e| e.to_string())
    } else {
        if key.get_string(VALUE_NAME).is_ok() {
            key.remove_value(VALUE_NAME).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
