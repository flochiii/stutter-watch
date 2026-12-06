//! Anti-cheat-safe click-through layered FPS HUD (no DLL hooks or process injection).
use crate::{
    collectors::pdh::wide,
    config::{HudConfig, HudCorner, HudLayout},
    dashboard::Dashboard,
};
use anyhow::{Result, ensure};
use std::collections::VecDeque;
use windows::{
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::*},
    },
    core::{PCWSTR, w},
};

const BG_RGB: (u8, u8, u8) = (18, 22, 27);
const BORDER_COLOR: COLORREF = COLORREF(0x004a3e36);
const TEXT: COLORREF = COLORREF(0x00ebe5e1);
const MUTED: COLORREF = COLORREF(0x00b7a79c);
const GREEN: COLORREF = COLORREF(0x0096dc72);
const BLUE: COLORREF = COLORREF(0x00ffad76);
const AMBER: COLORREF = COLORREF(0x0048c8ff);
const RED: COLORREF = COLORREF(0x006058ff);
const GRAPH_LINE_60: COLORREF = COLORREF(0x00906848);
const GRAPH_LINE_30: COLORREF = COLORREF(0x00387898);

pub struct Hud {
    hwnd: HWND,
    fonts: crate::theme::Fonts,
    font: HFONT,
    small_font: HFONT,
    language: String,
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
                316,
                180,
                None,
                None,
                None,
                None,
            )?;
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let fonts = crate::theme::Fonts::new();
            let font = fonts.font(13, dpi, language);
            let small_font = fonts.font(11, dpi, language);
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
        unsafe {
            if self.language != dash.config.language {
                let _ = DeleteObject(HGDIOBJ(self.font.0));
                let _ = DeleteObject(HGDIOBJ(self.small_font.0));
                self.font = self.fonts.font(13, self.dpi, &dash.config.language);
                self.small_font = self.fonts.font(11, self.dpi, &dash.config.language);
                self.language = dash.config.language.clone();
            }
            let (w, h) = self.desired_size(cfg);
            let (x, y) = corner_position(cfg.corner, w, h, self.dpi);
            self.ensure_buffers(w, h);
            self.paint_argb(dash, w, h);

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

    fn desired_size(&self, cfg: &HudConfig) -> (i32, i32) {
        let k = self.dpi as f64 / 96.0;
        let rows = [
            cfg.show_fps || cfg.show_low_1pct || cfg.show_frame_ms,
            cfg.show_cpu,
            cfg.show_gpu,
            cfg.show_ram,
            cfg.show_dpc_delay,
        ]
        .into_iter()
        .filter(|v| *v)
        .count()
        .max(1) as i32;
        match cfg.layout {
            HudLayout::CompactBar => {
                let mut w = 24;
                if cfg.show_fps {
                    w += 72;
                }
                if cfg.show_frame_ms {
                    w += 58;
                }
                if cfg.show_low_1pct {
                    w += 68;
                }
                if cfg.show_cpu {
                    w += 70;
                }
                if cfg.show_gpu {
                    w += 70;
                }
                if cfg.show_ram {
                    w += 70;
                }
                if cfg.show_dpc_delay {
                    w += 82;
                }
                if cfg.show_frametime_graph {
                    w += 130;
                }
                if cfg.show_fps_graph {
                    w += 120;
                }
                (((w.max(160)) as f64 * k) as i32, (36.0 * k) as i32)
            }
            HudLayout::StackedGraph => {
                let mut graph_h = 0;
                if cfg.show_frametime_graph {
                    graph_h += 58;
                }
                if cfg.show_fps_graph {
                    graph_h += 50;
                }
                let h = 18 + rows * 20 + graph_h;
                ((316.0 * k) as i32, (h.max(48) as f64 * k) as i32)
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

    unsafe fn paint_argb(&self, dash: &Dashboard, w: i32, h: i32) {
        unsafe {
            let count = (w * h) as usize;
            let cfg = &dash.config.hud;
            let bg_alpha = ((cfg.opacity_pct.min(100) as u32 * 238) / 100) as u8;
            let bg_pixel = premultiply_pixel(BG_RGB.0, BG_RGB.1, BG_RGB.2, bg_alpha);
            if !self.back_bits.is_null() {
                std::slice::from_raw_parts_mut(self.back_bits, count).fill(bg_pixel);
            }
            if !self.fg_bits.is_null() {
                std::slice::from_raw_parts_mut(self.fg_bits, count).fill(0);
            }

            if bg_alpha > 0 {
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

            self.paint_foreground(dash, w, h);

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

    unsafe fn paint_foreground(&self, dash: &Dashboard, w: i32, h: i32) {
        unsafe {
            let k = self.dpi as f64 / 96.0;
            let cfg = &dash.config.hud;
            let dc = self.fg_dc;

            SetBkMode(dc, TRANSPARENT);
            let old_font = SelectObject(dc, HGDIOBJ(self.font.0));

            let latest = dash.latest.as_deref();
            let fps = latest.and_then(|s| s.frames.fps);
            let low1 = latest.and_then(|s| s.frames.low_1pct_fps);
            let fms = latest.and_then(|s| s.frames.frame_time_ms);
            let cpu = latest.and_then(|s| s.cpu.usage_pct);
            let gpu = latest.and_then(|s| {
                s.gpu
                    .adapters
                    .iter()
                    .filter_map(|a| a.usage_pct)
                    .max_by(f64::total_cmp)
            });
            let ram = latest.and_then(|s| {
                (s.memory.total_bytes > 0)
                    .then(|| s.memory.used_bytes as f64 / s.memory.total_bytes as f64 * 100.0)
            });
            let dpc = latest.and_then(|s| s.dpc.time_pct);

            let fps_col = fps.map_or(MUTED, fps_severity_color);
            let ft_col = fms.map_or(MUTED, frametime_severity_color);
            let cpu_col = cpu.map_or(MUTED, |v| usage_severity_color(v, 75.0, 90.0, BLUE));
            let gpu_col = gpu.map_or(MUTED, |v| usage_severity_color(v, 75.0, 90.0, GREEN));
            let ram_col = ram.map_or(MUTED, |v| usage_severity_color(v, 80.0, 90.0, TEXT));
            let dpc_col = dpc.map_or(MUTED, |v| usage_severity_color(v, 1.5, 3.0, BLUE));

            match cfg.layout {
                HudLayout::CompactBar => {
                    let mut x = (10.0 * k) as i32;
                    let y = (9.0 * k) as i32;
                    if cfg.show_fps {
                        let txt = fps
                            .map(|v| format!("{v:.0} FPS"))
                            .unwrap_or_else(|| "— FPS".into());
                        draw_colored(dc, x, y, &txt, fps_col);
                        x += (72.0 * k) as i32;
                    }
                    if cfg.show_frame_ms {
                        let txt = fms
                            .map(|v| format!("{v:.1}ms"))
                            .unwrap_or_else(|| "—ms".into());
                        draw_colored(dc, x, y, &txt, ft_col);
                        x += (58.0 * k) as i32;
                    }
                    if cfg.show_low_1pct {
                        let txt = low1
                            .map(|v| format!("1% {v:.0}"))
                            .unwrap_or_else(|| "1% —".into());
                        draw_colored(dc, x, y, &txt, AMBER);
                        x += (68.0 * k) as i32;
                    }
                    if cfg.show_cpu {
                        let txt = cpu
                            .map(|v| format!("CPU {v:.0}%"))
                            .unwrap_or_else(|| "CPU —".into());
                        draw_colored(dc, x, y, &txt, cpu_col);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_gpu {
                        let txt = gpu
                            .map(|v| format!("GPU {v:.0}%"))
                            .unwrap_or_else(|| "GPU —".into());
                        draw_colored(dc, x, y, &txt, gpu_col);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_ram {
                        let txt = ram
                            .map(|v| format!("RAM {v:.0}%"))
                            .unwrap_or_else(|| "RAM —".into());
                        draw_colored(dc, x, y, &txt, ram_col);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_dpc_delay {
                        let txt = dpc
                            .map(|v| format!("DPC {v:.1}%"))
                            .unwrap_or_else(|| "DPC —".into());
                        draw_colored(dc, x, y, &txt, dpc_col);
                        x += (82.0 * k) as i32;
                    }
                    let graphs = cfg.show_frametime_graph as i32 + cfg.show_fps_graph as i32;
                    if graphs > 0 {
                        let avail = (w - x - (8.0 * k) as i32).max(40);
                        let each = (avail - (graphs - 1) * (6.0 * k) as i32) / graphs;
                        let mut gx = x;
                        if cfg.show_frametime_graph {
                            draw_frametime_graph(
                                dc,
                                self.small_font,
                                &dash.hud_frames,
                                RECT {
                                    left: gx,
                                    top: (5.0 * k) as i32,
                                    right: gx + each,
                                    bottom: h - (5.0 * k) as i32,
                                },
                                false,
                            );
                            gx += each + (6.0 * k) as i32;
                        }
                        if cfg.show_fps_graph {
                            draw_fps_graph(
                                dc,
                                self.small_font,
                                &dash.hud_frames,
                                RECT {
                                    left: gx,
                                    top: (5.0 * k) as i32,
                                    right: gx + each,
                                    bottom: h - (5.0 * k) as i32,
                                },
                                false,
                            );
                        }
                    }
                }
                HudLayout::StackedGraph => {
                    let pad = (10.0 * k) as i32;
                    let mut y = (8.0 * k) as i32;
                    let row_step = (20.0 * k) as i32;
                    if cfg.show_fps || cfg.show_low_1pct || cfg.show_frame_ms {
                        if cfg.show_fps {
                            let fps_s = fps
                                .map(|v| format!("{v:.0} FPS"))
                                .unwrap_or_else(|| "— FPS".into());
                            draw_colored(dc, pad, y, &fps_s, fps_col);
                        }
                        let right_s = match (cfg.show_low_1pct, low1, cfg.show_frame_ms, fms) {
                            (true, Some(l), true, Some(ms)) => format!("1% {l:.0} · {ms:.1} ms"),
                            (true, Some(l), _, _) => format!("1% {l:.0}"),
                            (_, _, true, Some(ms)) => format!("{ms:.1} ms"),
                            _ => String::new(),
                        };
                        if !right_s.is_empty() {
                            SelectObject(dc, HGDIOBJ(self.small_font.0));
                            draw_right(dc, w - pad, y + (1.0 * k) as i32, &right_s, ft_col);
                            SelectObject(dc, HGDIOBJ(self.font.0));
                        }
                        y += row_step;
                    }
                    if cfg.show_cpu {
                        draw_metric_row(
                            dc,
                            pad,
                            w - pad,
                            y,
                            "CPU",
                            cpu.map(|v| format!("{v:.0}%")),
                            cpu_col,
                        );
                        y += row_step;
                    }
                    if cfg.show_gpu {
                        draw_metric_row(
                            dc,
                            pad,
                            w - pad,
                            y,
                            "GPU",
                            gpu.map(|v| format!("{v:.0}%")),
                            gpu_col,
                        );
                        y += row_step;
                    }
                    if cfg.show_ram {
                        draw_metric_row(
                            dc,
                            pad,
                            w - pad,
                            y,
                            "RAM",
                            ram.map(|v| format!("{v:.0}%")),
                            ram_col,
                        );
                        y += row_step;
                    }
                    if cfg.show_dpc_delay {
                        draw_metric_row(
                            dc,
                            pad,
                            w - pad,
                            y,
                            "DPC",
                            dpc.map(|v| format!("{v:.1}%")),
                            dpc_col,
                        );
                        y += row_step;
                    }
                    if cfg.show_frametime_graph {
                        let gh = (52.0 * k) as i32;
                        draw_frametime_graph(
                            dc,
                            self.small_font,
                            &dash.hud_frames,
                            RECT {
                                left: pad,
                                top: y + (2.0 * k) as i32,
                                right: w - pad,
                                bottom: y + gh,
                            },
                            true,
                        );
                        y += gh + (6.0 * k) as i32;
                    }
                    if cfg.show_fps_graph {
                        let gh = (44.0 * k) as i32;
                        draw_fps_graph(
                            dc,
                            self.small_font,
                            &dash.hud_frames,
                            RECT {
                                left: pad,
                                top: y + (2.0 * k) as i32,
                                right: w - pad,
                                bottom: y + gh,
                            },
                            true,
                        );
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

unsafe fn draw_colored(dc: HDC, x: i32, y: i32, text: &str, color: COLORREF) {
    unsafe {
        SetTextColor(dc, color);
        let w = wide(text);
        let _ = TextOutW(dc, x, y, &w[..w.len().saturating_sub(1)]);
    }
}

unsafe fn draw_right(dc: HDC, right: i32, y: i32, text: &str, color: COLORREF) {
    unsafe {
        let w = wide(text);
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w[..w.len().saturating_sub(1)], &mut sz);
        draw_colored(dc, right - sz.cx, y, text, color);
    }
}

unsafe fn draw_metric_row(
    dc: HDC,
    left: i32,
    right: i32,
    y: i32,
    label: &str,
    value: Option<String>,
    color: COLORREF,
) {
    unsafe {
        draw_colored(dc, left, y, label, MUTED);
        draw_right(dc, right, y, value.as_deref().unwrap_or("—"), color);
    }
}

unsafe fn draw_frametime_graph(
    dc: HDC,
    small_font: HFONT,
    frames: &VecDeque<f32>,
    rect: RECT,
    show_labels: bool,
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
        let max_ms = frames
            .iter()
            .copied()
            .fold(35.0_f32, f32::max)
            .clamp(35.0, 100.0);

        // 16.67 ms (60 FPS) & 33.3 ms (30 FPS) reference lines
        for (target, col) in [(16.67_f32, GRAPH_LINE_60), (33.3_f32, GRAPH_LINE_30)] {
            if target <= max_ms {
                let y = rect.bottom - 1 - ((target / max_ms) * gh as f32) as i32;
                let pen = CreatePen(PS_SOLID, 1, col);
                let old = SelectObject(dc, HGDIOBJ(pen.0));
                let _ = MoveToEx(dc, rect.left + 1, y, None);
                let _ = LineTo(dc, rect.right - 1, y);
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }

        if !frames.is_empty() {
            let n = frames.len();
            let mut pts = Vec::with_capacity(n);
            let mut peak = 0.0_f32;
            for (i, &ft) in frames.iter().enumerate() {
                peak = peak.max(ft);
                let px = if n <= 1 {
                    rect.right - 2
                } else {
                    rect.left + 1 + ((i as f32 / (n - 1) as f32) * (gw - 1) as f32) as i32
                };
                let norm = (ft / max_ms).clamp(0.02, 1.0);
                let py = rect.bottom - 1 - (norm * (gh - 1) as f32) as i32;
                pts.push(POINT { x: px, y: py });
            }
            let line_col = frametime_severity_color(peak as f64);
            let pen = CreatePen(PS_SOLID, 1, line_col);
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            let _ = Polyline(dc, &pts);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        if show_labels {
            let old_f = SelectObject(dc, HGDIOBJ(small_font.0));
            draw_colored(dc, rect.left + 4, rect.top + 2, "FT", MUTED);
            let peak_s = frames
                .iter()
                .copied()
                .reduce(f32::max)
                .map(|v| format!("{v:.1}ms"))
                .unwrap_or_default();
            if !peak_s.is_empty() {
                draw_right(dc, rect.right - 4, rect.top + 2, &peak_s, TEXT);
            }
            SelectObject(dc, old_f);
        }
    }
}

unsafe fn draw_fps_graph(
    dc: HDC,
    small_font: HFONT,
    frames: &VecDeque<f32>,
    rect: RECT,
    show_labels: bool,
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
        let fps_vals: Vec<f32> = frames
            .iter()
            .filter_map(|&ft| (ft > 0.5).then_some((1000.0 / ft).min(360.0)))
            .collect();
        let max_fps = fps_vals.iter().copied().fold(90.0_f32, f32::max).max(60.0);

        if 60.0 <= max_fps {
            let y = rect.bottom - 1 - ((60.0 / max_fps) * gh as f32) as i32;
            let pen = CreatePen(PS_SOLID, 1, GRAPH_LINE_60);
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            let _ = MoveToEx(dc, rect.left + 1, y, None);
            let _ = LineTo(dc, rect.right - 1, y);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        if !fps_vals.is_empty() {
            let n = fps_vals.len();
            let mut pts = Vec::with_capacity(n);
            let mut min_fps = f32::MAX;
            for (i, &fv) in fps_vals.iter().enumerate() {
                min_fps = min_fps.min(fv);
                let px = if n <= 1 {
                    rect.right - 2
                } else {
                    rect.left + 1 + ((i as f32 / (n - 1) as f32) * (gw - 1) as f32) as i32
                };
                let norm = (fv / max_fps).clamp(0.02, 1.0);
                let py = rect.bottom - 1 - (norm * (gh - 1) as f32) as i32;
                pts.push(POINT { x: px, y: py });
            }
            let pen = CreatePen(PS_SOLID, 1, fps_severity_color(min_fps as f64));
            let old = SelectObject(dc, HGDIOBJ(pen.0));
            let _ = Polyline(dc, &pts);
            SelectObject(dc, old);
            let _ = DeleteObject(HGDIOBJ(pen.0));
        }

        if show_labels {
            let old_f = SelectObject(dc, HGDIOBJ(small_font.0));
            draw_colored(dc, rect.left + 4, rect.top + 2, "FPS", MUTED);
            if let Some(last) = fps_vals.last() {
                draw_right(
                    dc,
                    rect.right - 4,
                    rect.top + 2,
                    &format!("{last:.0}"),
                    TEXT,
                );
            }
            SelectObject(dc, old_f);
        }
    }
}

fn corner_position(corner: HudCorner, w: i32, h: i32, dpi: i32) -> (i32, i32) {
    let margin = (14.0 * dpi as f64 / 96.0) as i32;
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
        HudCorner::TopLeft | HudCorner::BottomLeft => work.left + margin,
        HudCorner::TopRight | HudCorner::BottomRight => {
            (work.right - w - margin).max(work.left + margin)
        }
    };
    let y = match corner {
        HudCorner::TopLeft | HudCorner::TopRight => work.top + margin,
        HudCorner::BottomLeft | HudCorner::BottomRight => {
            (work.bottom - h - margin).max(work.top + margin)
        }
    };
    (x, y)
}
