// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

//! DJI Mic Mini receiver status stream over WinUSB (interface MI_06).
//!
//! Protocol notes live in the original project's `docs/PROTOCOL.md`:
//! frames start with 0x55, length is at offset 1, CRC16-CCITT (reflected 0x8408)
//! with seed 0x3692 / residue 0x0000 (v2). Status frames are 54 / 86 / 118
//! bytes; each transmitter slot is 32 bytes starting at offset 52, battery
//! gauge is bits 2-4 of slot byte 7 and the charging flag is bit 1.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
};
use windows_sys::Win32::Devices::Usb::{
    GUID_DEVINTERFACE_USB_DEVICE, PIPE_TRANSFER_TIMEOUT, WINUSB_INTERFACE_HANDLE, WinUsb_Free,
    WinUsb_GetOverlappedResult, WinUsb_Initialize, WinUsb_ReadPipe, WinUsb_SetPipePolicy,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

const BULK_IN: u8 = 0x86;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TxInfo {
    pub unit: u8,
    /// 3-bit firmware gauge: 1 = full, 6 = low, 7 = empty / about to shut off.
    pub gauge: u8,
    pub charging: bool,
}

impl TxInfo {
    /// Remaining-charge levels out of 6: gauge 1 -> 6 (full), gauge 6 -> 1,
    /// gauge 7 -> 0 (empty, the transmitter is about to shut off).
    pub fn level(&self) -> u8 {
        (7u8.saturating_sub(self.gauge)).min(6)
    }
}

pub enum ReadOutcome {
    Data(Vec<u8>),
    Timeout,
    Error(u32),
}

pub struct Device {
    file: HANDLE,
    iface: WINUSB_INTERFACE_HANDLE,
}

impl Device {
    /// Opens the receiver's MI_06 interface, which must be bound to WinUSB.
    pub fn open(timeout_ms: u32) -> Result<Self, String> {
        let paths = enum_device_paths();
        let Some(path) = paths
            .into_iter()
            .find(|p| p.to_lowercase().contains("2ca3") && p.to_lowercase().contains("mi_06"))
        else {
            return Err("未找到接收器（请检查连接与 WinUSB 驱动）".into());
        };

        let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            // FILE_FLAG_OVERLAPPED is mandatory: a synchronous handle makes
            // WinUsb_Initialize fail with err=6 (ERROR_INVALID_HANDLE).
            let file = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            if file == INVALID_HANDLE_VALUE || file.is_null() {
                return Err(format!("打开设备失败 (err={})", GetLastError()));
            }
            let mut iface: WINUSB_INTERFACE_HANDLE = null_mut();
            if WinUsb_Initialize(file, &mut iface) == 0 {
                let err = GetLastError();
                CloseHandle(file);
                return Err(format!("WinUsb 初始化失败 (err={err})"));
            }
            let tmo = timeout_ms;
            WinUsb_SetPipePolicy(
                iface,
                BULK_IN,
                PIPE_TRANSFER_TIMEOUT,
                size_of::<u32>() as u32,
                &tmo as *const u32 as *const c_void,
            );
            Ok(Self { file, iface })
        }
    }

    /// Reads one bulk-IN chunk. On timeout the pending transfer is cancelled
    /// and reaped before the OVERLAPPED, event and buffer are released;
    /// otherwise the kernel can write into freed memory and crash the process.
    pub fn read_chunk(&self, timeout_ms: u32) -> ReadOutcome {
        const SIZE: usize = 512;
        unsafe {
            let ev = CreateEventW(null(), 1, 0, null());
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = ev;
            let mut buf = vec![0u8; SIZE];
            let mut got: u32 = 0;

            let outcome = if WinUsb_ReadPipe(
                self.iface,
                BULK_IN,
                buf.as_mut_ptr(),
                SIZE as u32,
                &mut got,
                &ov,
            ) != 0
            {
                buf.truncate(got as usize);
                ReadOutcome::Data(buf)
            } else {
                let err = GetLastError();
                if err != ERROR_IO_PENDING {
                    ReadOutcome::Error(err)
                } else if WaitForSingleObject(ev, timeout_ms) != WAIT_OBJECT_0 {
                    CancelIoEx(self.file, &ov);
                    WaitForSingleObject(ev, 1000);
                    WinUsb_GetOverlappedResult(self.iface, &ov, &mut got, 0);
                    ReadOutcome::Timeout
                } else if WinUsb_GetOverlappedResult(self.iface, &ov, &mut got, 0) == 0 {
                    ReadOutcome::Error(GetLastError())
                } else {
                    buf.truncate(got as usize);
                    ReadOutcome::Data(buf)
                }
            };

            CloseHandle(ev);
            outcome
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            WinUsb_Free(self.iface);
            CloseHandle(self.file);
        }
    }
}

fn enum_device_paths() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let hdev: HDEVINFO = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_USB_DEVICE,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if hdev == -1 || hdev == 0 {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut did: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            did.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(
                hdev,
                null(),
                &GUID_DEVINTERFACE_USB_DEVICE,
                index,
                &mut did,
            ) == 0
            {
                break;
            }
            index += 1;

            let mut need: u32 = 0;
            SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &did,
                null_mut(),
                0,
                &mut need,
                null_mut(),
            );
            if need == 0 {
                continue;
            }

            let mut buf = vec![0u8; need as usize];
            (buf.as_mut_ptr() as *mut u32)
                .write(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32);
            if SetupDiGetDeviceInterfaceDetailW(
                hdev,
                &did,
                buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W,
                need,
                &mut need,
                null_mut(),
            ) != 0
            {
                let units = &buf[4..];
                let mut chars = Vec::new();
                let mut i = 0;
                while i + 1 < units.len() {
                    let c = u16::from_le_bytes([units[i], units[i + 1]]);
                    if c == 0 {
                        break;
                    }
                    chars.push(c);
                    i += 2;
                }
                out.push(String::from_utf16_lossy(&chars));
            }
        }
        SetupDiDestroyDeviceInfoList(hdev);
    }
    out
}

pub fn crc16(data: &[u8], seed: u16) -> u16 {
    let mut c = seed;
    for &b in data {
        c ^= b as u16;
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0x8408 } else { c >> 1 };
        }
    }
    c
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameCheck {
    /// A frame header with a plausible length is present but more bytes are needed.
    Incomplete(usize),
    /// No valid frame starts at offset 0; resync on the next 0x55.
    Invalid,
    /// A complete frame of this length with a valid CRC starts at offset 0.
    Valid(usize),
}

pub fn frame_check(buf: &[u8]) -> FrameCheck {
    if buf.is_empty() || buf[0] != 0x55 {
        return FrameCheck::Invalid;
    }
    if buf.len() < 2 {
        return FrameCheck::Incomplete(0);
    }
    let len = buf[1] as usize;
    if !(8..=256).contains(&len) {
        return FrameCheck::Invalid;
    }
    if buf.len() < len {
        return FrameCheck::Incomplete(len);
    }
    let frame = &buf[..len];
    if crc16(frame, 0x3692) == 0x0000 || crc16(frame, 0x0000) == 0xBB01 {
        FrameCheck::Valid(len)
    } else {
        FrameCheck::Invalid
    }
}

/// v2 status push: 54 / 86 / 118 bytes = 54 + 32 per connected TX.
pub fn is_status_frame(fr: &[u8]) -> bool {
    matches!(fr.len(), 54 | 86 | 118)
        && fr[9] == 0x5B
        && fr[10] == 0x03
        && fr[11] == 0x03
}

pub fn decode_status(fr: &[u8]) -> Vec<TxInfo> {
    let mut out = Vec::new();
    if fr.len() < 86 {
        return out;
    }
    let n = (fr.len() - 54) / 32;
    for k in 0..n {
        let start = 52 + k * 32;
        let slot = &fr[start..start + 32];
        let code = (slot[7] >> 2) & 0x07;
        out.push(TxInfo {
            unit: slot[1],
            gauge: code,
            charging: slot[7] & 0x02 != 0,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_v2_residue() {
        // Build a synthetic v2 status frame: 86 bytes, TX1 slot at 52.
        let mut fr = vec![0u8; 86];
        fr[0] = 0x55;
        fr[1] = 86;
        fr[2] = 2;
        fr[9] = 0x5B;
        fr[10] = 0x03;
        fr[11] = 0x03;
        fr[52 + 1] = 1; // TX1
        fr[52 + 7] = (4 << 2) | 0x02; // gauge 4, charging
        let crc = crc16(&fr[..84], 0x3692);
        fr[84] = (crc & 0xFF) as u8;
        fr[85] = (crc >> 8) as u8;
        assert_eq!(frame_check(&fr), FrameCheck::Valid(86));
        assert!(is_status_frame(&fr));
        let tx = decode_status(&fr);
        assert_eq!(
            tx,
            vec![TxInfo { unit: 1, gauge: 4, charging: true }]
        );
        assert_eq!(tx[0].level(), 3);
        assert_eq!(TxInfo { unit: 1, gauge: 1, charging: false }.level(), 6);
        assert_eq!(TxInfo { unit: 1, gauge: 6, charging: false }.level(), 1);
        assert_eq!(TxInfo { unit: 1, gauge: 7, charging: false }.level(), 0);
        assert_eq!(frame_check(&fr[..40]), FrameCheck::Incomplete(86));
    }
}
