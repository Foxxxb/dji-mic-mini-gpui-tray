// SPDX-License-Identifier: LicenseRef-MITNC-1.1
// Rights-Reserved: TDM reserved under EU 2019/790 Art. 4(3), subject to LICENSE

//! Tray icon artwork, rasterized into a 64x64 RGBA bitmap.
//!
//! Two styles, mirroring the original Python tray widget:
//! - Digits: a coloured badge with the remaining-charge level (`5/6`) drawn as 3x5 pixel digits
//! - Battery: a battery outline with a fill proportional to the 7-step gauge
//!
//! Everything is drawn with signed-distance shapes at 4x supersampling and
//! box-filtered down to 64x64 so the small notification-area icon stays crisp.

use crate::state::IconStyle;

pub const ICON_SIZE: u32 = 64;
const SS: usize = 4;
const N: usize = ICON_SIZE as usize * SS;

type Color = [u8; 3];

const GREEN: Color = [0x16, 0xa3, 0x4a];
const RED: Color = [0xdc, 0x26, 0x26];
const AMBER: Color = [0xd9, 0x77, 0x06];
const BLUE: Color = [0x25, 0x63, 0xeb];
const LIGHT_BLUE: Color = [0x60, 0xa5, 0xfa];
const GRAY_BG: Color = [0x4b, 0x55, 0x63];
const GRAY_FG: Color = [0xd1, 0xd5, 0xdb];
const RING_OFF: Color = [0xe5, 0xe7, 0xeb];
const HALO: Color = [0x11, 0x18, 0x27];
const SLASH: Color = [0x9c, 0xa3, 0xaf];

const DIGITS: &[(char, [&str; 5])] = &[
    ('0', ["111", "101", "101", "101", "111"]),
    ('1', ["010", "110", "010", "010", "111"]),
    ('2', ["111", "001", "111", "100", "111"]),
    ('3', ["111", "001", "111", "001", "111"]),
    ('4', ["101", "101", "111", "001", "001"]),
    ('5', ["111", "100", "111", "001", "111"]),
    ('6', ["111", "100", "111", "101", "111"]),
    ('7', ["111", "001", "001", "001", "001"]),
    ('8', ["111", "101", "111", "101", "111"]),
    ('9', ["111", "101", "111", "001", "111"]),
    ('-', ["000", "000", "111", "000", "000"]),
    ('/', ["001", "001", "010", "100", "100"]),
];

struct Canvas {
    px: Vec<[f32; 4]>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            px: vec![[0.0; 4]; N * N],
        }
    }

    fn blend(&mut self, x: usize, y: usize, color: Color, alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        let dst = &mut self.px[y * N + x];
        let sa = alpha;
        let da = dst[3];
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            return;
        }
        for c in 0..3 {
            let sc = color[c] as f32 / 255.0;
            dst[c] = (sc * sa + dst[c] * da * (1.0 - sa)) / oa;
        }
        dst[3] = oa;
    }

    /// Fills (or strokes, with `stroke > 0`) a rounded rectangle in 64px space.
    fn rounded_rect(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        radius: f32,
        stroke: Option<f32>,
        color: Color,
    ) {
        let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        let (hx, hy) = ((x1 - x0) * 0.5, (y1 - y0) * 0.5);
        let r = radius.min(hx).min(hy);
        let px0 = (x0 * SS as f32).floor().max(0.0) as usize;
        let py0 = (y0 * SS as f32).floor().max(0.0) as usize;
        let px1 = ((x1 * SS as f32).ceil() as usize).min(N);
        let py1 = ((y1 * SS as f32).ceil() as usize).min(N);
        for py in py0..py1 {
            let y = (py as f32 + 0.5) / SS as f32;
            for px in px0..px1 {
                let x = (px as f32 + 0.5) / SS as f32;
                let dx = (x - cx).abs() - (hx - r);
                let dy = (y - cy).abs() - (hy - r);
                let outside = dx.max(0.0).powi(2) + dy.max(0.0).powi(2);
                let d = outside.sqrt() + dx.max(dy).min(0.0) - r;
                let hit = match stroke {
                    Some(w) => d <= 0.0 && d >= -w,
                    None => d <= 0.0,
                };
                if hit {
                    self.blend(px, py, color, 1.0);
                }
            }
        }
    }

    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: Color) {
        let half = width * 0.5;
        let min_x = ((x0.min(x1) - half) * SS as f32).floor().max(0.0) as usize;
        let min_y = ((y0.min(y1) - half) * SS as f32).floor().max(0.0) as usize;
        let max_x = (((x0.max(x1) + half) * SS as f32).ceil() as usize).min(N);
        let max_y = (((y0.max(y1) + half) * SS as f32).ceil() as usize).min(N);
        let (vx, vy) = (x1 - x0, y1 - y0);
        let len2 = (vx * vx + vy * vy).max(1e-6);
        for py in min_y..max_y {
            let y = (py as f32 + 0.5) / SS as f32;
            for px in min_x..max_x {
                let x = (px as f32 + 0.5) / SS as f32;
                let t = (((x - x0) * vx + (y - y0) * vy) / len2).clamp(0.0, 1.0);
                let ddx = x - (x0 + t * vx);
                let ddy = y - (y0 + t * vy);
                if ddx * ddx + ddy * ddy <= half * half {
                    self.blend(px, py, color, 1.0);
                }
            }
        }
    }

    fn text(&mut self, text: &str, x0: f32, y0: f32, scale: f32, color: Color) {
        let mut x = x0;
        for ch in text.chars() {
            if let Some((_, rows)) = DIGITS.iter().find(|(c, _)| *c == ch) {
                for (ry, row) in rows.iter().enumerate() {
                    for (rx, bit) in row.bytes().enumerate() {
                        if bit == b'1' {
                            let px = x + rx as f32 * scale;
                            let py = y0 + ry as f32 * scale;
                            self.rounded_rect(px, py, px + scale, py + scale, 0.0, None, color);
                        }
                    }
                }
            }
            x += 4.0 * scale;
        }
    }

    /// Box-filter the supersampled buffer down to 64x64 straight RGBA bytes.
    fn finish(&self) -> Vec<u8> {
        let out = ICON_SIZE as usize;
        let mut rgba = vec![0u8; out * out * 4];
        for y in 0..out {
            for x in 0..out {
                let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                for sy in 0..SS {
                    for sx in 0..SS {
                        let p = self.px[(y * SS + sy) * N + (x * SS + sx)];
                        r += p[0] * p[3];
                        g += p[1] * p[3];
                        b += p[2] * p[3];
                        a += p[3];
                    }
                }
                let idx = (y * out + x) * 4;
                let total = (SS * SS) as f32;
                if a > 0.0 {
                    rgba[idx] = ((r / a) * 255.0).round().clamp(0.0, 255.0) as u8;
                    rgba[idx + 1] = ((g / a) * 255.0).round().clamp(0.0, 255.0) as u8;
                    rgba[idx + 2] = ((b / a) * 255.0).round().clamp(0.0, 255.0) as u8;
                }
                rgba[idx + 3] = ((a / total) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
        rgba
    }
}

/// Returns 64x64 RGBA pixels for the tray icon.
pub fn render(style: IconStyle, gauge: Option<u8>, charging: bool, offline: bool) -> Vec<u8> {
    match style {
        IconStyle::Digits => digits_icon(gauge, charging, offline),
        IconStyle::Battery => battery_icon(gauge, charging, offline),
    }
}

fn digits_icon(gauge: Option<u8>, charging: bool, offline: bool) -> Vec<u8> {
    let mut c = Canvas::new();
    let (bg, fg, label) = match (offline, gauge) {
        (false, Some(g)) => {
            let level = 7u8.saturating_sub(g).min(6);
            let bg = if charging {
                GREEN
            } else if g >= 6 {
                RED
            } else if g == 5 {
                AMBER
            } else {
                BLUE
            };
            (bg, [0xff, 0xff, 0xff], format!("{level}/6"))
        }
        _ => (GRAY_BG, GRAY_FG, "--".to_string()),
    };

    c.rounded_rect(0.0, 0.0, 64.0, 64.0, 15.0, None, bg);

    let n = label.chars().count() as f32;
    let mut s = 4.0;
    for cand in [9.0f32, 8.0, 7.0, 6.0, 5.0, 4.0] {
        if n * 3.0 * cand + (n - 1.0) * cand <= 56.0 {
            s = cand;
            break;
        }
    }
    let w = n * 3.0 * s + (n - 1.0) * s;
    let x0 = (64.0 - w) / 2.0;
    let y0 = (64.0 - 5.0 * s) / 2.0;
    c.text(&label, x0, y0, s, fg);
    c.finish()
}

fn battery_icon(gauge: Option<u8>, charging: bool, offline: bool) -> Vec<u8> {
    let mut c = Canvas::new();
    let ring = if offline {
        GRAY_FG
    } else if charging {
        GREEN
    } else if gauge.is_some_and(|g| g >= 6) {
        RED
    } else {
        RING_OFF
    };

    // Dark halo under a light ring -> readable on both dark and light taskbars.
    c.rounded_rect(10.0, 18.0, 50.0, 46.0, 7.0, Some(8.0), HALO);
    c.rounded_rect(10.0, 18.0, 50.0, 46.0, 7.0, Some(4.0), ring);
    c.rounded_rect(51.0, 26.0, 58.0, 38.0, 2.0, None, ring);

    if let Some(g) = gauge.filter(|_| !offline) {
        let frac = (7u8.saturating_sub(g).min(6) as f32 / 6.0).clamp(0.0, 1.0);
        let inner_w = 28.0 * frac;
        if inner_w >= 2.0 {
            let col = if charging {
                GREEN
            } else if g >= 6 {
                RED
            } else if g == 5 {
                AMBER
            } else {
                LIGHT_BLUE
            };
            c.rounded_rect(16.0, 24.0, 16.0 + inner_w, 40.0, 3.0, None, col);
        }
    }
    if offline {
        c.line(42.0, 10.0, 22.0, 54.0, 5.0, SLASH);
    }
    c.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_opaque_badge_for_digits() {
        let px = render(IconStyle::Digits, Some(2), false, false);
        assert_eq!(px.len(), 64 * 64 * 4);
        // Centre of the badge must be opaque; the rounded corner transparent.
        let center = (32 * 64 + 32) * 4;
        assert_eq!(px[center + 3], 255);
        assert_eq!(px[3], 0);
    }

    #[test]
    fn offline_badge_is_gray() {
        let px = render(IconStyle::Digits, None, false, true);
        let center = (8 * 64 + 8) * 4;
        assert_eq!(&px[center..center + 3], &GRAY_BG);
    }
}
