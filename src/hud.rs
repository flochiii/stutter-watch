//! Anti-cheat-safe click-through layered FPS HUD (no DLL hooks or process injection).
use crate::{
    collectors::pdh::wide,
    config::{
        HudAccent, HudConfig, HudCorner, HudGraphConfig, HudGraphStyle, HudLayout, HudMetric,
    },
    dashboard::{Dashboard, HudLiveBuffer},
};
use anyhow::{Result, ensure};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

const BG_RGB: (u8, u8, u8) = (14, 17, 22);
const BORDER_COLOR: COLORREF = COLORREF(0x004a3e36);
const OUTLINE_COLOR: COLORREF = COLORREF(0x00040506);
const TEXT: COLORREF = COLORREF(0x00ebe5e1);
const MUTED: COLORREF = COLORREF(0x00b7a79c);
const RTSS_ORANGE: COLORREF = COLORREF(0x002898ff);
const GREEN: COLORREF = COLORREF(0x0096dc72);
const BLUE: COLORREF = COLORREF(0x00ffad76);
const AMBER: COLORREF = COLORREF(0x0048c8ff);
const RED: COLORREF = COLORREF(0x006058ff);
const GRAPH_LINE_60: COLORREF = COLORREF(0x00906848);
const GRAPH_LINE_30: COLORREF = COLORREF(0x00387898);

const SERIES_COLORS: [COLORREF; 6] = [RTSS_ORANGE, BLUE, GREEN, AMBER, RED, TEXT];

pub struct Hud {
    hwnd: HWND,
    fonts: crate::theme::Fonts,
    font: HFONT,
    small_font: HFONT,
    language: String,
    font_key: (u8, u8),
    dpi: i32,
    visible: bool,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_bits: *mut u32,
    fg_dc: HDC,
    fg_bmp: HBITMAP,
    fg_bits: *mut u32,
    buf_w: i32,
    buf_h: i32,
}

impl Hud {
    pub fn new(language: &str) -> Result<Self> {
        unsafe {
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW,
                w!("STATIC"),
                PCWSTR(wide("Stutter Watch HUD").as_ptr()),
                WS_POPUP,
                16,
                16,
                240,
                140,
                None,
                None,
                None,
                None,
            )?;
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let fonts = crate::theme::Fonts::new();
            let font = fonts.font(11, dpi, language);
            let small_font = fonts.font(8, dpi, language);
            let screen = GetDC(None);
            let back_dc = CreateCompatibleDC(Some(screen));
            let fg_dc = CreateCompatibleDC(Some(screen));
            let _ = ReleaseDC(None, screen);
            ensure!(
                !back_dc.is_invalid() && !fg_dc.is_invalid(),
                "CreateCompatibleDC failed"
            );
            Ok(Self {
                hwnd,
                fonts,
                font,
                small_font,
                language: language.into(),
                font_key: (11, 100),
                dpi,
                visible: false,
                back_dc,
                back_bmp: HBITMAP::default(),
                back_bits: std::ptr::null_mut(),
                fg_dc,
                fg_bmp: HBITMAP::default(),
                fg_bits: std::ptr::null_mut(),
                buf_w: 0,
                buf_h: 0,
            })
        }
    }

    pub fn update(&mut self, dash: &Dashboard) {
        let cfg = &dash.config.hud;
        let should_show =
            !dash.paused && (cfg.enabled || (cfg.auto_show_in_game && dash.game_active));
        if !should_show {
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            return;
        }
        let live = dash.hud_live.lock().map(|g| g.clone()).unwrap_or_default();
        unsafe {
            let desired_key = (cfg.font_size, cfg.scale_pct);
            if self.language != dash.config.language || self.font_key != desired_key {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
                let _ = DeleteObject(HGDIOBJ(self.small_font.0));
                let main_sz = ((cfg.font_size as f64) * (cfg.scale_pct as f64 / 100.0))
                    .round()
                    .clamp(8.0, 28.0) as i32;
                let small_sz = (main_sz - 3).max(7);
                self.font = self.fonts.font(main_sz, self.dpi, &dash.config.language);
                self.small_font = self.fonts.font(small_sz, self.dpi, &dash.config.language);
                self.language = dash.config.language.clone();
                self.font_key = desired_key;
            }
            let (w, h) = self.desired_size(cfg);
            let (x, y) = corner_position(cfg.corner, cfg.margin_x, cfg.margin_y, w, h, self.dpi);
            self.ensure_buffers(w, h);
            self.paint_argb(dash, &live, w, h);

            let pt_dst = POINT { x, y };
            let sz = SIZE { cx: w, cy: h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&pt_dst),
                Some(&sz),
                Some(self.back_dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            if !self.visible {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOMOVE | SWP_NOSIZE,
                );
                self.visible = true;
            }
        }
    }

    fn desired_size(&self, cfg: &HudConfig) -> (i32, i32) {
        let k = (self.dpi as f64 / 96.0) * (cfg.scale_pct as f64 / 100.0);
        let row_h = (cfg.font_size as f64 + 4.0).max(14.0);
        let has_fps_row = cfg.show_fps || cfg.show_low_1pct || cfg.show_frame_ms;
        let has_gpu_row = cfg.show_gpu
            || cfg.show_gpu_temp
            || cfg.show_gpu_clock
            || cfg.show_gpu_power
            || cfg.show_vram;
        let rows = [
            has_fps_row,
            has_gpu_row,
            cfg.show_cpu,
            cfg.show_ram,
            cfg.show_dpc_delay,
        ]
        .into_iter()
        .filter(|v| *v)
        .count() as i32;

        let gw = cfg.graph_width.clamp(120, 600) as f64;
        let gh = cfg.graph_height.clamp(24, 140) as f64;
        let g_count = cfg.graphs.len() as i32;

        match cfg.layout {
            HudLayout::CompactBar => {
                let mut text_w = 12.0;
                if cfg.show_fps {
                    text_w += 54.0;
                }
                if cfg.show_frame_ms {
                    text_w += 46.0;
                }
                if cfg.show_low_1pct {
                    text_w += 88.0;
                }
                if has_gpu_row {
                    text_w += 68.0;
                }
                if cfg.show_cpu {
                    text_w += 54.0;
                }
                if cfg.show_ram {
                    text_w += 54.0;
                }
                if cfg.show_dpc_delay {
                    text_w += 58.0;
                }
                let graphs_w = if g_count > 0 { gw + 8.0 } else { 0.0 };
                let total_w = (text_w + graphs_w).max(120.0);
                let total_h = (row_h + 12.0).max(if g_count > 0 { 30.0 } else { 24.0 });
                ((total_w * k) as i32, (total_h * k) as i32)
            }
            HudLayout::StackedGraph => {
                let mut text_w: f64 = 196.0;
                if has_gpu_row {
                    let extras = cfg.show_gpu_temp as i32
                        + cfg.show_gpu_clock as i32
                        + cfg.show_gpu_power as i32
                        + cfg.show_vram as i32;
                    text_w = text_w.max(120.0 + extras as f64 * 46.0);
                }
                let panel_w = if g_count > 0 {
                    (gw + 12.0).max(text_w)
                } else {
                    text_w
                };
                let graphs_h = g_count as f64 * (gh + 4.0);
                let total_h = 8.0 + rows as f64 * row_h + graphs_h;
                ((panel_w * k) as i32, (total_h.max(26.0) * k) as i32)
            }
        }
    }

    unsafe fn ensure_buffers(&mut self, w: i32, h: i32) {
        unsafe {
            if self.buf_w == w
                && self.buf_h == h
                && !self.back_bmp.is_invalid()
                && !self.fg_bmp.is_invalid()
            {
                return;
            }
            let (back_bmp, back_bits) = create_argb_dib(self.back_dc, w, h);
            let old_back = SelectObject(self.back_dc, HGDIOBJ(back_bmp.0));
            if !self.back_bmp.is_invalid() && old_back.0 == self.back_bmp.0 {
                let _ = DeleteObject(HGDIOBJ(self.back_bmp.0));
            }
            self.back_bmp = back_bmp;
            self.back_bits = back_bits;

            let (fg_bmp, fg_bits) = create_argb_dib(self.fg_dc, w, h);
            let old_fg = SelectObject(self.fg_dc, HGDIOBJ(fg_bmp.0));
            if !self.fg_bmp.is_invalid() && old_fg.0 == self.fg_bmp.0 {
                let _ = DeleteObject(HGDIOBJ(self.fg_bmp.0));
            }
            self.fg_bmp = fg_bmp;
            self.fg_bits = fg_bits;

            self.buf_w = w;
            self.buf_h = h;
        }
    }

    unsafe fn paint_argb(&self, dash: &Dashboard, live: &HudLiveBuffer, w: i32, h: i32) {
        unsafe {
            let count = (w * h) as usize;
            let cfg = &dash.config.hud;
            let bg_alpha = ((cfg.opacity_pct.min(100) as u32 * 232) / 100) as u8;
            let bg_pixel = premultiply_pixel(BG_RGB.0, BG_RGB.1, BG_RGB.2, bg_alpha);
            if !self.back_bits.is_null() {
                std::slice::from_raw_parts_mut(self.back_bits, count).fill(bg_pixel);
            }
            if !self.fg_bits.is_null() {
                std::slice::from_raw_parts_mut(self.fg_bits, count).fill(0);
            }

            if bg_alpha > 20 {
                let pen = CreatePen(PS_SOLID, 1, BORDER_COLOR);
                let old_pen = SelectObject(self.fg_dc, HGDIOBJ(pen.0));
                let _ = MoveToEx(self.fg_dc, 0, 0, None);
                let _ = LineTo(self.fg_dc, w - 1, 0);
                let _ = LineTo(self.fg_dc, w - 1, h - 1);
                let _ = LineTo(self.fg_dc, 0, h - 1);
                let _ = LineTo(self.fg_dc, 0, 0);
                SelectObject(self.fg_dc, old_pen);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }

            self.paint_foreground(dash, live, w, h);

            if !self.back_bits.is_null() && !self.fg_bits.is_null() {
                let dst = std::slice::from_raw_parts_mut(self.back_bits, count);
                let src = std::slice::from_raw_parts(self.fg_bits, count);
                for (d, &s) in dst.iter_mut().zip(src.iter()) {
                    if (s & 0x00ff_ffff) != 0 {
                        *d = 0xff00_0000 | (s & 0x00ff_ffff);
                    }
                }
            }
        }
    }

    unsafe fn paint_foreground(&self, dash: &Dashboard, live: &HudLiveBuffer, w: i32, h: i32) {
        unsafe {
            let k = (self.dpi as f64 / 96.0) * (dash.config.hud.scale_pct as f64 / 100.0);
            let cfg = &dash.config.hud;
            let dc = self.fg_dc;
            let outline = cfg.text_outline;

            SetBkMode(dc, TRANSPARENT);
            let old_font = SelectObject(dc, HGDIOBJ(self.font.0));

            let fps = live.display_fps;
            let low1 = live.display_low_1pct;
            let fms = live.display_ft_ms;
            let cpu = live.latest[HudMetric::CpuPct as usize];
            let gpu = live.latest[HudMetric::GpuPct as usize];
            let gpu_temp = live.latest[HudMetric::GpuTempC as usize];
            let gpu_clk = live.latest[HudMetric::GpuClockMHz as usize];
            let gpu_pwr = live.latest[HudMetric::GpuPowerW as usize];
            let vram = live.latest[HudMetric::VramPct as usize];
            let ram = live.latest[HudMetric::RamPct as usize];
            let dpc = live.latest[HudMetric::DpcPct as usize];

            let label_col = accent_label_color(cfg.accent);
            let fps_col = match cfg.accent {
                HudAccent::Severity => fps.map_or(MUTED, fps_severity_color),
                _ => TEXT,
            };
            let ft_col = match cfg.accent {
                HudAccent::Severity => fms.map_or(MUTED, frametime_severity_color),
                _ => TEXT,
            };
            let cpu_col = match cfg.accent {
                HudAccent::Severity => {
                    cpu.map_or(MUTED, |v| usage_severity_color(v, 75.0, 90.0, BLUE))
                }
                _ => TEXT,
            };
            let gpu_col = match cfg.accent {
                HudAccent::Severity => {
                    gpu.map_or(MUTED, |v| usage_severity_color(v, 75.0, 90.0, GREEN))
                }
                _ => TEXT,
            };
            let ram_col = match cfg.accent {
                HudAccent::Severity => {
                    ram.map_or(MUTED, |v| usage_severity_color(v, 80.0, 90.0, TEXT))
                }
                _ => TEXT,
            };
            let dpc_col = match cfg.accent {
                HudAccent::Severity => {
                    dpc.map_or(MUTED, |v| usage_severity_color(v, 1.5, 3.0, BLUE))
                }
                _ => TEXT,
            };

            let row_h = ((cfg.font_size as f64 + 4.0).max(14.0) * k) as i32;
            let pad = (6.0 * k) as i32;

            match cfg.layout {
                HudLayout::CompactBar => {
                    let mut x = pad;
                    let y = (4.0 * k) as i32;
                    if cfg.show_fps {
                        draw_kv_inline(
                            dc,
                            &mut x,
                            y,
                            "FPS ",
                            &fps.map(|v| format!("{v:.0}")).unwrap_or_else(|| "—".into()),
                            label_col,
                            fps_col,
                            outline,
                        );
                        x += (6.0 * k) as i32;
                    }
                    if cfg.show_frame_ms {
                        let txt = fms
                            .map(|v| format!("{v:.1}ms"))
                            .unwrap_or_else(|| "—ms".into());
                        draw_text(dc, x, y, &txt, ft_col, outline);
                        x += text_width(dc, &txt) + (6.0 * k) as i32;
                    }
                    if cfg.show_low_1pct {
                        draw_kv_inline(
                            dc,
                            &mut x,
                            y,
                            "1% (2s) ",
                            &low1
                                .map(|v| format!("{v:.0}"))
                                .unwrap_or_else(|| "—".into()),
                            label_col,
                            TEXT,
                            outline,
                        );
                        x += (6.0 * k) as i32;
                    }
                    if cfg.show_gpu {
                        draw_kv_inline(
                            dc,
                            &mut x,
                            y,
                            "GPU ",
                            &gpu.map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                            label_col,
                            gpu_col,
                            outline,
                        );
                        x += (6.0 * k) as i32;
                    }
                    if cfg.show_cpu {
                        draw_kv_inline(
                            dc,
                            &mut x,
                            y,
                            "CPU ",
                            &cpu.map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                            label_col,
                            cpu_col,
                            outline,
                        );
                        x += (6.0 * k) as i32;
                    }
                    if cfg.show_ram {
                        draw_kv_inline(
                            dc,
                            &mut x,
                            y,
                            "RAM ",
                            &ram.map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                            label_col,
                            ram_col,
                            outline,
                        );
                        x += (6.0 * k) as i32;
                    }
                    if cfg.show_dpc_delay {
                        draw_kv_inline(
                            dc,
                            &mut x,
                            y,
                            "DPC ",
                            &dpc.map(|v| format!("{v:.1}%"))
                                .unwrap_or_else(|| "—".into()),
                            label_col,
                            dpc_col,
                            outline,
                        );
                        x += (6.0 * k) as i32;
                    }
                    let n = cfg.graphs.len() as i32;
                    if n > 0 {
                        let avail = (w - x - pad).max(40);
                        let gap = (4.0 * k) as i32;
                        let each = ((avail - (n - 1) * gap) / n).max(20);
                        let mut gx = x;
                        for g in &cfg.graphs {
                            draw_multi_graph(
                                dc,
                                self.small_font,
                                live,
                                g,
                                RECT {
                                    left: gx,
                                    top: (3.0 * k) as i32,
                                    right: gx + each,
                                    bottom: h - (3.0 * k) as i32,
                                },
                                false,
                                outline,
                            );
                            gx += each + gap;
                        }
                    }
                }
                HudLayout::StackedGraph => {
                    let mut y = (4.0 * k) as i32;
                    if cfg.show_fps || cfg.show_low_1pct || cfg.show_frame_ms {
                        let mut rx = pad;
                        if cfg.show_fps {
                            draw_kv_inline(
                                dc,
                                &mut rx,
                                y,
                                "FPS ",
                                &fps.map(|v| format!("{v:.0}")).unwrap_or_else(|| "—".into()),
                                label_col,
                                fps_col,
                                outline,
                            );
                        }
                        let right_s = match (cfg.show_low_1pct, low1, cfg.show_frame_ms, fms) {
                            (true, Some(l), true, Some(ms)) => format!("1% (2s) {l:.0}  {ms:.1}ms"),
                            (true, Some(l), _, _) => format!("1% (2s) {l:.0}"),
                            (_, _, true, Some(ms)) => format!("{ms:.1}ms"),
                            (true, None, true, None) => "1% (2s) —  —ms".into(),
                            (true, None, false, _) => "1% (2s) —".into(),
                            (false, _, true, None) => "—ms".into(),
                            _ => String::new(),
                        };
                        if !right_s.is_empty() {
                            draw_right(dc, w - pad, y, &right_s, ft_col, outline);
                        }
                        y += row_h;
                    }
                    let has_gpu_row = cfg.show_gpu
                        || cfg.show_gpu_temp
                        || cfg.show_gpu_clock
                        || cfg.show_gpu_power
                        || cfg.show_vram;
                    if has_gpu_row {
                        let mut parts = Vec::new();
                        if cfg.show_gpu_temp {
                            parts.push(
                                gpu_temp
                                    .map(|v| format!("{v:.0}°C"))
                                    .unwrap_or_else(|| "—°C".into()),
                            );
                        }
                        if cfg.show_gpu {
                            parts.push(
                                gpu.map(|v| format!("{v:.0}%"))
                                    .unwrap_or_else(|| "—%".into()),
                            );
                        }
                        if cfg.show_gpu_power {
                            parts.push(
                                gpu_pwr
                                    .map(|v| format!("{v:.0}W"))
                                    .unwrap_or_else(|| "—W".into()),
                            );
                        }
                        if cfg.show_gpu_clock {
                            parts.push(
                                gpu_clk
                                    .map(|v| format!("{v:.0}MHz"))
                                    .unwrap_or_else(|| "—MHz".into()),
                            );
                        }
                        if cfg.show_vram {
                            parts.push(
                                vram.map(|v| format!("V:{v:.0}%"))
                                    .unwrap_or_else(|| "V:—".into()),
                            );
                        }
                        draw_text(dc, pad, y, "GPU", label_col, outline);
                        draw_right(dc, w - pad, y, &parts.join("  "), gpu_col, outline);
                        y += row_h;
                    }
                    if cfg.show_cpu {
                        draw_text(dc, pad, y, "CPU", label_col, outline);
                        draw_right(
                            dc,
                            w - pad,
                            y,
                            &cpu.map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                            cpu_col,
                            outline,
                        );
                        y += row_h;
                    }
                    if cfg.show_ram {
                        draw_text(dc, pad, y, "RAM", label_col, outline);
                        draw_right(
                            dc,
                            w - pad,
                            y,
                            &ram.map(|v| format!("{v:.0}%"))
                                .unwrap_or_else(|| "—".into()),
                            ram_col,
                            outline,
                        );
                        y += row_h;
                    }
                    if cfg.show_dpc_delay {
                        draw_text(dc, pad, y, "DPC", label_col, outline);
                        draw_right(
                            dc,
                            w - pad,
                            y,
                            &dpc.map(|v| format!("{v:.1}%"))
                                .unwrap_or_else(|| "—".into()),
                            dpc_col,
                            outline,
                        );
                        y += row_h;
                    }
                    let gh = (cfg.graph_height.clamp(24, 140) as f64 * k) as i32;
                    let gap = (4.0 * k) as i32;
                    for g in &cfg.graphs {
                        draw_multi_graph(
                            dc,
                            self.small_font,
                            live,
                            g,
                            RECT {
                                left: pad,
                                top: y,
                                right: w - pad,
                                bottom: y + gh,
                            },
                            true,
                            outline,
                        );
                        y += gh + gap;
                    }
                }
            }
            SelectObject(dc, old_font);
        }
    }
}

impl Drop for Hud {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.back_bmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.back_bmp.0));
            }
            if !self.fg_bmp.is_invalid() {
                let _ = DeleteObject(HGDIOBJ(self.fg_bmp.0));
            }
            let _ = DeleteDC(self.back_dc);
            let _ = DeleteDC(self.fg_dc);
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            let _ = DeleteObject(HGDIOBJ(self.small_font.0));
        }
    }
}

unsafe fn create_argb_dib(dc: HDC, w: i32, h: i32) -> (HBITMAP, *mut u32) {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w.max(1),
            biHeight: -h.max(1),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let bmp = unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
        .unwrap_or_default();
    (bmp, bits as *mut u32)
}

fn premultiply_pixel(r: u8, g: u8, b: u8, a: u8) -> u32 {
    let a32 = a as u32;
    let pr = ((r as u32 * a32) + 127) / 255;
    let pg = ((g as u32 * a32) + 127) / 255;
    let pb = ((b as u32 * a32) + 127) / 255;
    (a32 << 24) | (pr << 16) | (pg << 8) | pb
}

fn accent_label_color(accent: HudAccent) -> COLORREF {
    match accent {
        HudAccent::RtssOrange => RTSS_ORANGE,
        HudAccent::Severity => MUTED,
        HudAccent::Cyan => BLUE,
        HudAccent::Green => GREEN,
        HudAccent::White => TEXT,
    }
}

fn usage_severity_color(val: f64, warn: f64, crit: f64, normal: COLORREF) -> COLORREF {
    if val >= crit {
        RED
    } else if val >= warn {
        AMBER
    } else {
        normal
    }
}

fn fps_severity_color(fps: f64) -> COLORREF {
    if fps < 30.0 {
        RED
    } else if fps < 60.0 {
        AMBER
    } else {
        GREEN
    }
}

fn frametime_severity_color(ms: f64) -> COLORREF {
    if ms > 33.3 {
        RED
    } else if ms > 16.7 {
        AMBER
    } else {
        GREEN
    }
}

unsafe fn text_width(dc: HDC, text: &str) -> i32 {
    unsafe {
        let w = wide(text);
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w[..w.len().saturating_sub(1)], &mut sz);
        sz.cx
    }
}

unsafe fn draw_text(dc: HDC, x: i32, y: i32, text: &str, color: COLORREF, outline: bool) {
    unsafe {
        let w = wide(text);
        let slice = &w[..w.len().saturating_sub(1)];
        if outline {
            SetTextColor(dc, OUTLINE_COLOR);
            for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let _ = TextOutW(dc, x + dx, y + dy, slice);
            }
        }
        SetTextColor(dc, color);
        let _ = TextOutW(dc, x, y, slice);
    }
}

unsafe fn draw_right(dc: HDC, right: i32, y: i32, text: &str, color: COLORREF, outline: bool) {
    unsafe {
        let w = text_width(dc, text);
        draw_text(dc, right - w, y, text, color, outline);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_kv_inline(
    dc: HDC,
    x: &mut i32,
    y: i32,
    label: &str,
    val: &str,
    label_col: COLORREF,
    val_col: COLORREF,
    outline: bool,
) {
    unsafe {
        draw_text(dc, *x, y, label, label_col, outline);
        *x += text_width(dc, label);
        draw_text(dc, *x, y, val, val_col, outline);
        *x += text_width(dc, val);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_multi_graph(
    dc: HDC,
    small_font: HFONT,
    live: &HudLiveBuffer,
    graph: &HudGraphConfig,
    rect: RECT,
    show_labels: bool,
    outline: bool,
) {
    unsafe {
        let border_pen = CreatePen(PS_SOLID, 1, BORDER_COLOR);
        let old_pen = SelectObject(dc, HGDIOBJ(border_pen.0));
        let _ = MoveToEx(dc, rect.left, rect.top, None);
        let _ = LineTo(dc, rect.right - 1, rect.top);
        let _ = LineTo(dc, rect.right - 1, rect.bottom - 1);
        let _ = LineTo(dc, rect.left, rect.bottom - 1);
        let _ = LineTo(dc, rect.left, rect.top);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(HGDIOBJ(border_pen.0));

        let gw = (rect.right - rect.left - 2).max(1);
        let gh = (rect.bottom - rect.top - 2).max(1);

        // Compute auto-scaled range across all wired metrics in this graph.
        let mut min_v = f32::MAX;
        let mut max_v = f32::MIN;
        for &m in &graph.metrics {
            for &v in &live.series[m as usize] {
                min_v = min_v.min(v);
                max_v = max_v.max(v);
            }
        }
        if min_v > max_v {
            min_v = 0.0;
            max_v = 100.0;
        }
        let is_pct_only = graph.metrics.iter().all(|m| {
            matches!(
                m,
                HudMetric::CpuPct | HudMetric::GpuPct | HudMetric::RamPct | HudMetric::VramPct
            )
        });
        let lo = if is_pct_only {
            0.0_f32
        } else {
            (min_v * 0.9).min(0.0)
        };
        let hi = if is_pct_only {
            100.0_f32
        } else {
            (max_v * 1.1).max(lo + 10.0)
        };
        let span = (hi - lo).max(1.0);

        if graph.metrics.contains(&HudMetric::FrametimeMs) {
            for (target, col) in [(16.67_f32, GRAPH_LINE_60), (33.3_f32, GRAPH_LINE_30)] {
                if target <= hi {
                    let norm = ((target - lo) / span).clamp(0.0, 1.0);
                    let y = rect.bottom - 1 - (norm * (gh - 1) as f32) as i32;
                    let pen = CreatePen(PS_SOLID, 1, col);
                    let old = SelectObject(dc, HGDIOBJ(pen.0));
                    let _ = MoveToEx(dc, rect.left + 1, y, None);
                    let _ = LineTo(dc, rect.right - 1, y);
                    SelectObject(dc, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
            }
        } else if graph.metrics.contains(&HudMetric::Fps) && 60.0 <= hi {
            let norm = ((60.0 - lo) / span).clamp(0.0, 1.0);
            let y = rect.bottom - 1 - (norm * (gh - 1) as f32) as i32;
            let pen = CreatePen(PS_SOLID, 1, GRAPH_LINE_60);
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            let _ = MoveToEx(dc, rect.left + 1, y, None);
            let _ = LineTo(dc, rect.right - 1, y);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        for (idx, &m) in graph.metrics.iter().enumerate() {
            let ring = &live.series[m as usize];
            if ring.is_empty() {
                continue;
            }
            let col = SERIES_COLORS[idx % SERIES_COLORS.len()];
            let n = ring.len();
            let mut pts = Vec::with_capacity(n);
            for (i, &val) in ring.iter().enumerate() {
                let px = if n <= 1 {
                    rect.right - 2
                } else {
                    rect.left + 1 + ((i as f32 / (n - 1) as f32) * (gw - 1) as f32) as i32
                };
                let norm = ((val - lo) / span).clamp(0.02, 1.0);
                let py = rect.bottom - 1 - (norm * (gh - 1) as f32) as i32;
                pts.push(POINT { x: px, y: py });
            }
            let pen = CreatePen(PS_SOLID, 1, col);
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            match graph.style {
                HudGraphStyle::Line => {
                    let _ = Polyline(dc, &pts);
                }
                HudGraphStyle::Area => {
                    for p in &pts {
                        let _ = MoveToEx(dc, p.x, p.y, None);
                        let _ = LineTo(dc, p.x, rect.bottom - 1);
                    }
                    let _ = Polyline(dc, &pts);
                }
                HudGraphStyle::Bars => {
                    for p in &pts {
                        let _ = MoveToEx(dc, p.x, p.y, None);
                        let _ = LineTo(dc, p.x, rect.bottom - 1);
                    }
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        if show_labels {
            let old_f = SelectObject(dc, HGDIOBJ(small_font.0));
            let val_s = graph
                .metrics
                .first()
                .and_then(|&m| live.series[m as usize].back().map(|v| (m, *v)))
                .map(|(m, v)| format_metric_value(m, v as f64));
            let val_w = val_s.as_deref().map_or(0, |s| text_width(dc, s) + 6);
            if let Some(ref vs) = val_s {
                draw_right(dc, rect.right - 3, rect.top + 1, vs, TEXT, outline);
            }
            let max_x = rect.right - 3 - val_w;
            let mut lx = rect.left + 3;
            if graph.metrics.is_empty() {
                draw_text(dc, lx, rect.top + 1, "—", MUTED, outline);
            } else {
                for (idx, &m) in graph.metrics.iter().enumerate() {
                    if idx > 0 {
                        let sep_w = text_width(dc, "+");
                        if lx + sep_w + 4 > max_x {
                            break;
                        }
                        draw_text(dc, lx, rect.top + 1, "+", MUTED, outline);
                        lx += sep_w;
                    }
                    let lbl = m.short_label();
                    let lw = text_width(dc, lbl);
                    if lx + lw > max_x {
                        if lx + text_width(dc, "…") <= max_x {
                            draw_text(dc, lx, rect.top + 1, "…", MUTED, outline);
                        }
                        break;
                    }
                    let col = SERIES_COLORS[idx % SERIES_COLORS.len()];
                    draw_text(dc, lx, rect.top + 1, lbl, col, outline);
                    lx += lw;
                }
            }
            SelectObject(dc, old_f);
        }
    }
}

fn format_metric_value(m: HudMetric, v: f64) -> String {
    match m {
        HudMetric::FrametimeMs | HudMetric::PresentWorkMs | HudMetric::DiskLatencyMs => {
            format!("{v:.1}ms")
        }
        HudMetric::Fps | HudMetric::GpuClockMHz | HudMetric::WindowResponseMs => format!("{v:.0}"),
        HudMetric::GpuTempC => format!("{v:.0}°C"),
        HudMetric::GpuPowerW => format!("{v:.0}W"),
        HudMetric::DpcPct => format!("{v:.1}%"),
        HudMetric::CpuPct | HudMetric::GpuPct | HudMetric::VramPct | HudMetric::RamPct => {
            format!("{v:.0}%")
        }
    }
}

fn corner_position(
    corner: HudCorner,
    margin_x: u16,
    margin_y: u16,
    w: i32,
    h: i32,
    dpi: i32,
) -> (i32, i32) {
    let mx = (margin_x as f64 * dpi as f64 / 96.0) as i32;
    let my = (margin_y as f64 * dpi as f64 / 96.0) as i32;
    let mut work = RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    let x = match corner {
        HudCorner::TopLeft | HudCorner::BottomLeft => work.left + mx,
        HudCorner::TopRight | HudCorner::BottomRight => (work.right - w - mx).max(work.left + mx),
    };
    let y = match corner {
        HudCorner::TopLeft | HudCorner::TopRight => work.top + my,
        HudCorner::BottomLeft | HudCorner::BottomRight => (work.bottom - h - my).max(work.top + my),
    };
    (x, y)
}
