// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::state::SharedState;
use crate::winusb::{Device, FrameCheck, ReadOutcome, decode_status, frame_check, is_status_frame};

/// Keeps the receiver's vendor interface open and refreshes the shared state
/// from the status frames it pushes. Reconnects on its own when the device
/// goes away or comes back.
pub fn spawn(shared: Arc<SharedState>) {
    thread::Builder::new()
        .name("dji-reader".into())
        .spawn(move || run(shared))
        .expect("spawn reader thread");
}

fn run(shared: Arc<SharedState>) {
    loop {
        let device = match Device::open(300) {
            Ok(d) => d,
            Err(msg) => {
                shared.set_message(msg);
                thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        shared.set_message("已连接，等待状态帧…");
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match device.read_chunk(300) {
                ReadOutcome::Error(_) => {
                    shared.set_message("读取失败，正在重连…");
                    break;
                }
                ReadOutcome::Timeout => continue,
                ReadOutcome::Data(chunk) => {
                    buf.extend_from_slice(&chunk);
                    loop {
                        match frame_check(&buf) {
                            FrameCheck::Valid(len) => {
                                let frame: Vec<u8> = buf.drain(..len).collect();
                                if is_status_frame(&frame) {
                                    shared.set_status(decode_status(&frame));
                                }
                            }
                            FrameCheck::Incomplete(_) => break,
                            FrameCheck::Invalid => {
                                // Resync on the next 0x55. If byte 0 already is
                                // 0x55 it is a false start, so skip past it.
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
        drop(device);
        thread::sleep(Duration::from_millis(1500));
    }
}
