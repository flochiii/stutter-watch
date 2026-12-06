//! Anti-cheat-safe click-through layered FPS HUD (no DLL hooks or process injection).
use crate::{
    collectors::pdh::wide,
    config::{HudConfig, HudCorner, HudLayout},
    dashboard::Dashboard,
    design,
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

const BG: COLORREF = COLORREF(0x001b1612);
const BORDER: COLORREF = COLORREF(0x004a3e36);
const TEXT: COLORREF = COLORREF(0x00ebe5e1);
const MUTED: COLORREF = COLORREF(0x00b7a79c);
const GREEN: COLORREF = COLORREF(0x0096dc72);
const BLUE: COLORREF = COLORREF(0x00ffad76);
const AMBER: COLORREF = COLORREF(0x005cb6ef);
const RED: COLORREF = COLORREF(0x007068ff);
const GRAPH_BG: COLORREF = COLORREF(0x0013100d);

pub struct Hud {
    hwnd: HWND,
    fonts: crate::theme::Fonts,
    font: HFONT,
    small_font: HFONT,
    language: String,
    dpi: i32,
    visible: bool,
    opacity: u8,
    back_dc: HDC,
    back_bmp: HBITMAP,
    back_w: i32,
    back_h: i32,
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
                220,
                120,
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
            let _ = ReleaseDC(None, screen);
            ensure!(!back_dc.is_invalid(), "CreateCompatibleDC failed");
            Ok(Self {
                hwnd,
                fonts,
                font,
                small_font,
                language: language.into(),
                dpi,
                visible: false,
                opacity: 85,
                back_dc,
                back_bmp: HBITMAP::default(),
                back_w: 0,
                back_h: 0,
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
            let alpha = ((cfg.opacity_pct.clamp(40, 100) as u32 * 255) / 100) as u8;
            if !self.visible || self.opacity != alpha {
                let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
                self.opacity = alpha;
            }
            let (w, h) = self.desired_size(cfg);
            let (x, y) = corner_position(cfg.corner, w, h, self.dpi);
            self.ensure_buffer(w, h);
            self.paint_buffer(dash, w, h);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                w,
                h,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            let dc = GetDC(Some(self.hwnd));
            let _ = BitBlt(dc, 0, 0, w, h, Some(self.back_dc), 0, 0, SRCCOPY);
            let _ = ReleaseDC(Some(self.hwnd), dc);
            self.visible = true;
        }
    }

    fn desired_size(&self, cfg: &HudConfig) -> (i32, i32) {
        let k = self.dpi as f64 / 96.0;
        let rows = [
            cfg.show_fps || cfg.show_low_1pct,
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
                    w += 108;
                }
                if cfg.show_low_1pct {
                    w += 72;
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
                    w += 96;
                }
                (((w.max(160)) as f64 * k) as i32, (34.0 * k) as i32)
            }
            HudLayout::StackedGraph => {
                let graph_h = if cfg.show_frametime_graph { 48 } else { 0 };
                let h = 16 + rows * 20 + graph_h;
                ((224.0 * k) as i32, (h.max(44) as f64 * k) as i32)
            }
        }
    }

    unsafe fn ensure_buffer(&mut self, w: i32, h: i32) {
        unsafe {
            if self.back_w == w && self.back_h == h && !self.back_bmp.is_invalid() {
                return;
            }
            let screen = GetDC(None);
            let bmp = CreateCompatibleBitmap(screen, w.max(1), h.max(1));
            let _ = ReleaseDC(None, screen);
            let old = SelectObject(self.back_dc, HGDIOBJ(bmp.0));
            if !self.back_bmp.is_invalid() && old.0 == self.back_bmp.0 {
                let _ = DeleteObject(HGDIOBJ(self.back_bmp.0));
            }
            self.back_bmp = bmp;
            self.back_w = w;
            self.back_h = h;
        }
    }

    unsafe fn paint_buffer(&self, dash: &Dashboard, w: i32, h: i32) {
        unsafe {
            let k = self.dpi as f64 / 96.0;
            let cfg = &dash.config.hud;
            let rect = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            let bg_brush = CreateSolidBrush(BG);
            FillRect(self.back_dc, &rect, bg_brush);
            let _ = DeleteObject(HGDIOBJ(bg_brush.0));

            let pen = CreatePen(PS_SOLID, 1, BORDER);
            let old_pen = SelectObject(self.back_dc, HGDIOBJ(pen.0));
            let _ = MoveToEx(self.back_dc, 0, 0, None);
            let _ = LineTo(self.back_dc, w - 1, 0);
            let _ = LineTo(self.back_dc, w - 1, h - 1);
            let _ = LineTo(self.back_dc, 0, h - 1);
            let _ = LineTo(self.back_dc, 0, 0);
            SelectObject(self.back_dc, old_pen);
            let _ = DeleteObject(HGDIOBJ(pen.0));

            SetBkMode(self.back_dc, TRANSPARENT);
            let old_font = SelectObject(self.back_dc, HGDIOBJ(self.font.0));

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

            match cfg.layout {
                HudLayout::CompactBar => {
                    let mut x = (10.0 * k) as i32;
                    let y = (8.0 * k) as i32;
                    if cfg.show_fps {
                        let txt = match (fps, fms) {
                            (Some(f), Some(ms)) => format!("{f:.0} FPS {ms:.1}ms"),
                            (Some(f), None) => format!("{f:.0} FPS"),
                            _ => "— FPS".into(),
                        };
                        draw_colored(self.back_dc, x, y, &txt, GREEN);
                        x += (108.0 * k) as i32;
                    }
                    if cfg.show_low_1pct {
                        let txt = low1
                            .map(|v| format!("1% {v:.0}"))
                            .unwrap_or_else(|| "1% —".into());
                        draw_colored(self.back_dc, x, y, &txt, AMBER);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_cpu {
                        let txt = cpu
                            .map(|v| format!("CPU {v:.0}%"))
                            .unwrap_or_else(|| "CPU —".into());
                        draw_colored(self.back_dc, x, y, &txt, BLUE);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_gpu {
                        let txt = gpu
                            .map(|v| format!("GPU {v:.0}%"))
                            .unwrap_or_else(|| "GPU —".into());
                        draw_colored(self.back_dc, x, y, &txt, TEXT);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_ram {
                        let txt = ram
                            .map(|v| format!("RAM {v:.0}%"))
                            .unwrap_or_else(|| "RAM —".into());
                        draw_colored(self.back_dc, x, y, &txt, MUTED);
                        x += (70.0 * k) as i32;
                    }
                    if cfg.show_dpc_delay {
                        let txt = dpc
                            .map(|v| format!("DPC {v:.1}%"))
                            .unwrap_or_else(|| "DPC —".into());
                        draw_colored(self.back_dc, x, y, &txt, AMBER);
                        x += (80.0 * k) as i32;
                    }
                    if cfg.show_frametime_graph {
                        let gx = x.min(w - (94.0 * k) as i32);
                        let gw = (w - gx - (8.0 * k) as i32).max(20);
                        draw_frametime_graph(
                            self.back_dc,
                            &dash.hud_frames,
                            RECT {
                                left: gx,
                                top: (5.0 * k) as i32,
                                right: gx + gw,
                                bottom: h - (5.0 * k) as i32,
                            },
                        );
                    }
                }
                HudLayout::StackedGraph => {
                    let pad = (10.0 * k) as i32;
                    let mut y = (8.0 * k) as i32;
                    let row_step = (20.0 * k) as i32;
                    if cfg.show_fps || cfg.show_low_1pct {
                        let fps_s = fps
                            .map(|v| format!("{v:.0} FPS"))
                            .unwrap_or_else(|| "— FPS".into());
                        draw_colored(self.back_dc, pad, y, &fps_s, GREEN);
                        let right_s = match (cfg.show_low_1pct, low1, fms) {
                            (true, Some(l), Some(ms)) => format!("1% {l:.0} · {ms:.1} ms"),
                            (true, Some(l), None) => format!("1% {l:.0}"),
                            (_, _, Some(ms)) => format!("{ms:.1} ms"),
                            _ => String::new(),
                        };
                        if !right_s.is_empty() {
                            SelectObject(self.back_dc, HGDIOBJ(self.small_font.0));
                            draw_right(
                                self.back_dc,
                                w - pad,
                                y + (1.0 * k) as i32,
                                &right_s,
                                AMBER,
                            );
                            SelectObject(self.back_dc, HGDIOBJ(self.font.0));
                        }
                        y += row_step;
                    }
                    if cfg.show_cpu {
                        draw_metric_row(
                            self.back_dc,
                            pad,
                            w - pad,
                            y,
                            "CPU",
                            cpu.map(|v| format!("{v:.0}%")),
                            BLUE,
                        );
                        y += row_step;
                    }
                    if cfg.show_gpu {
                        draw_metric_row(
                            self.back_dc,
                            pad,
                            w - pad,
                            y,
                            "GPU",
                            gpu.map(|v| format!("{v:.0}%")),
                            TEXT,
                        );
                        y += row_step;
                    }
                    if cfg.show_ram {
                        draw_metric_row(
                            self.back_dc,
                            pad,
                            w - pad,
                            y,
                            "RAM",
                            ram.map(|v| format!("{v:.0}%")),
                            MUTED,
                        );
                        y += row_step;
                    }
                    if cfg.show_dpc_delay {
                        draw_metric_row(
                            self.back_dc,
                            pad,
                            w - pad,
                            y,
                            "DPC",
                            dpc.map(|v| format!("{v:.1}%")),
                            AMBER,
                        );
                        y += row_step;
                    }
                    if cfg.show_frametime_graph {
                        draw_frametime_graph(
                            self.back_dc,
                            &dash.hud_frames,
                            RECT {
                                left: pad,
                                top: y + (4.0 * k) as i32,
                                right: w - pad,
                                bottom: h - (8.0 * k) as i32,
                            },
                        );
                    }
                }
            }
            SelectObject(self.back_dc, old_font);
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
            if !self.back_dc.is_invalid() {
                let _ = DeleteDC(self.back_dc);
            }
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            let _ = DeleteObject(HGDIOBJ(self.small_font.0));
        }
    }
}

fn corner_position(corner: HudCorner, w: i32, h: i32, dpi: i32) -> (i32, i32) {
    let margin = (design::MARGIN as f64 * dpi as f64 / 96.0) as i32;
    let mut work = RECT::default();
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut work as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    if work.right <= work.left || work.bottom <= work.top {
        work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
    }
    match corner {
        HudCorner::TopLeft => (work.left + margin, work.top + margin),
        HudCorner::TopRight => (work.right - w - margin, work.top + margin),
        HudCorner::BottomLeft => (work.left + margin, work.bottom - h - margin),
        HudCorner::BottomRight => (work.right - w - margin, work.bottom - h - margin),
    }
}

unsafe fn draw_colored(dc: HDC, x: i32, y: i32, text: &str, color: COLORREF) {
    unsafe {
        SetTextColor(dc, color);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let _ = TextOutW(dc, x, y, &wide);
    }
}

unsafe fn draw_right(dc: HDC, right_x: i32, y: i32, text: &str, color: COLORREF) {
    unsafe {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
        SetTextColor(dc, color);
        let _ = TextOutW(dc, right_x - sz.cx, y, &wide);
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

unsafe fn draw_frametime_graph(dc: HDC, frames: &std::collections::VecDeque<f32>, rect: RECT) {
    unsafe {
        if rect.right - rect.left < 8 || rect.bottom - rect.top < 8 {
            return;
        }
        let bg = CreateSolidBrush(GRAPH_BG);
        FillRect(dc, &rect, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));
        let border = CreatePen(PS_SOLID, 1, BORDER);
        let old = SelectObject(dc, HGDIOBJ(border.0));
        let _ = MoveToEx(dc, rect.left, rect.top, None);
        let _ = LineTo(dc, rect.right - 1, rect.top);
        let _ = LineTo(dc, rect.right - 1, rect.bottom - 1);
        let _ = LineTo(dc, rect.left, rect.bottom - 1);
        let _ = LineTo(dc, rect.left, rect.top);
        SelectObject(dc, old);
        let _ = DeleteObject(HGDIOBJ(border.0));

        if frames.is_empty() {
            return;
        }
        let max_ms = frames
            .iter()
            .copied()
            .fold(33.3f32, f32::max)
            .clamp(16.7, 100.0);
        let inner_w = (rect.right - rect.left - 2).max(1);
        let inner_h = (rect.bottom - rect.top - 2).max(1);
        // Subtle 16.6ms (60 FPS) budget line
        let budget_y = rect.bottom - 1 - ((16.67 / max_ms) * inner_h as f32).round() as i32;
        if budget_y > rect.top + 1 && budget_y < rect.bottom - 1 {
            let b_pen = CreatePen(PS_SOLID, 1, COLORREF(0x002d343e));
            let prev = SelectObject(dc, HGDIOBJ(b_pen.0));
            let _ = MoveToEx(dc, rect.left + 1, budget_y, None);
            let _ = LineTo(dc, rect.right - 1, budget_y);
            SelectObject(dc, prev);
            let _ = DeleteObject(HGDIOBJ(b_pen.0));
        }
        let green_pen = CreatePen(PS_SOLID, 1, GREEN);
        let warn_pen = CreatePen(PS_SOLID, 1, AMBER);
        let spike_pen = CreatePen(PS_SOLID, 1, RED);
        let count = frames.len();
        let skip = count.saturating_sub(inner_w as usize);
        let slice_len = count - skip;
        let start_x = rect.right - 1 - slice_len as i32;
        let prev = SelectObject(dc, HGDIOBJ(green_pen.0));
        for (i, &ms) in frames.iter().skip(skip).enumerate() {
            let x = start_x + i as i32;
            let bar_h = ((ms / max_ms).clamp(0.05, 1.0) * inner_h as f32).round() as i32;
            let pen = if ms >= 33.3 {
                spike_pen
            } else if ms >= 16.7 {
                warn_pen
            } else {
                green_pen
            };
            SelectObject(dc, HGDIOBJ(pen.0));
            let _ = MoveToEx(dc, x, rect.bottom - 1, None);
            let _ = LineTo(dc, x, rect.bottom - 1 - bar_h);
        }
        SelectObject(dc, prev);
        let _ = DeleteObject(HGDIOBJ(green_pen.0));
        let _ = DeleteObject(HGDIOBJ(warn_pen.0));
        let _ = DeleteObject(HGDIOBJ(spike_pen.0));
    }
}
