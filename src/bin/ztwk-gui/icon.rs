//! Procedural crisp "Z" application icon generator for `ztwk-gui`.
//!
//! Generates clean RGBA pixels in memory with zero external image assets or crates,
//! powering the Windows titlebar, taskbar (`egui::IconData`), and System Tray (`HICON`).

use std::mem::zeroed;
use std::ptr::null_mut;

use eframe::egui;
use windows_sys::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

/// Builds a crisp 64x64 RGBA "Z" icon for `eframe`'s window titlebar and Windows taskbar.
pub fn build_egui_icon() -> egui::IconData {
    let size = 64u32;
    let rgba = render_z_rgba(size);
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Builds a native Win32 `HICON` (32x32) matching the exact "Z" icon for the System Tray.
///
/// Caller should destroy the returned handle via `DestroyIcon` when finished.
pub fn build_win32_hicon() -> HICON {
    let size = 32u32;
    let rgba = render_z_rgba(size);

    // Win32 32-bit icons expect BGRA byte order.
    let mut bgra = Vec::with_capacity(rgba.len());
    let (pixels, _) = rgba.as_chunks::<4>();
    for px in pixels {
        bgra.push(px[2]); // B
        bgra.push(px[1]); // G
        bgra.push(px[0]); // R
        bgra.push(px[3]); // A
    }

    // 1-bit monochrome AND mask (all zeros = fully opaque using the 32-bit alpha channel).
    let mask_bytes = vec![0u8; ((size * size) / 8) as usize];

    // SAFETY: Creates temporary color and mask bitmaps, builds an `HICON` via `CreateIconIndirect`,
    // and frees the temporary bitmaps immediately (Windows clones them into the icon).
    unsafe {
        let color_bmp = CreateBitmap(
            size as i32,
            size as i32,
            1,
            32,
            bgra.as_ptr().cast(),
        );
        let mask_bmp = CreateBitmap(
            size as i32,
            size as i32,
            1,
            1,
            mask_bytes.as_ptr().cast(),
        );

        if color_bmp.is_null() || mask_bmp.is_null() {
            if !color_bmp.is_null() {
                DeleteObject(color_bmp);
            }
            if !mask_bmp.is_null() {
                DeleteObject(mask_bmp);
            }
            return null_mut();
        }

        let mut info: ICONINFO = zeroed();
        info.fIcon = 1;
        info.hbmColor = color_bmp;
        info.hbmMask = mask_bmp;

        let hicon = CreateIconIndirect(&info);
        DeleteObject(color_bmp);
        DeleteObject(mask_bmp);
        hicon
    }
}

/// Renders a crisp, clean, anti-aliased geometric "Z" emblem onto a dark obsidian square.
fn render_z_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut buf = vec![0u8; (size * size * 4) as usize];

    // Palette matching ZTWK's sharp technical dark aesthetic.
    let bg = [15u8, 20, 30, 255];
    let border = [56u8, 168, 235, 255];
    let glyph = [125u8, 211, 252, 255];

    let margin = s * 0.22;
    let left = margin;
    let right = s - margin;
    let top = margin;
    let bottom = s - margin;
    let bar_thickness = (s * 0.135).max(2.2);
    let diag_half_width = (s * 0.095).max(1.8);
    let corner_r = (s * 0.14).max(2.0);
    let border_w = (s * 0.045).max(1.2);

    for py in 0..size {
        for px in 0..size {
            let x = px as f32 + 0.5;
            let y = py as f32 + 0.5;

            // Signed distance to rounded square outer silhouette.
            let half = s * 0.5;
            let dx = (x - half).abs() - (half - corner_r);
            let dy = (y - half).abs() - (half - corner_r);
            let outside = (dx.max(0.0).hypot(dy.max(0.0))) + dx.max(dy).min(0.0) - corner_r;

            let idx = ((py * size + px) * 4) as usize;
            if outside > 0.5 {
                // Transparent outside the rounded corners.
                buf[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            let mut color = if outside > -border_w { border } else { bg };

            // Geometric "Z": top bar, bottom bar, and clean diagonal from (right, top) to (left, bottom).
            let in_top_bar =
                x >= left && x <= right && y >= top && y <= top + bar_thickness;
            let in_bottom_bar =
                x >= left && x <= right && y >= bottom - bar_thickness && y <= bottom;

            let mut in_diag = false;
            if y >= top && y <= bottom && x >= left && x <= right {
                // Line from (right - bar_thickness*0.35, top + bar_thickness*0.5)
                // to (left + bar_thickness*0.35, bottom - bar_thickness*0.5)
                let ax = right - bar_thickness * 0.25;
                let ay = top + bar_thickness * 0.5;
                let bx = left + bar_thickness * 0.25;
                let by = bottom - bar_thickness * 0.5;
                let dist = point_to_segment_dist(x, y, ax, ay, bx, by);
                if dist <= diag_half_width {
                    in_diag = true;
                }
            }

            if in_top_bar || in_bottom_bar || in_diag {
                color = glyph;
            }

            // Smooth anti-aliasing on outer rounded border edge.
            let alpha = (0.5 - outside).clamp(0.0, 1.0);
            color[3] = (color[3] as f32 * alpha).round() as u8;
            buf[idx..idx + 4].copy_from_slice(&color);
        }
    }

    buf
}

fn point_to_segment_dist(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let abx = bx - ax;
    let aby = by - ay;
    let len_sq = abx * abx + aby * aby;
    if len_sq <= f32::EPSILON {
        return (px - ax).hypot(py - ay);
    }
    let t = (((px - ax) * abx + (py - ay) * aby) / len_sq).clamp(0.0, 1.0);
    let cx = ax + t * abx;
    let cy = ay + t * aby;
    (px - cx).hypot(py - cy)
}
