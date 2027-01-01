//! A small native dark palette. Controls retain their Win32 input/accessibility behavior.
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{Controls::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | ((g as u32) << 8) | ((b as u32) << 16))
}
const fn palette(value: [u8; 3]) -> COLORREF {
    rgb(value[0], value[1], value[2])
}
pub const BACKGROUND: COLORREF = palette(crate::design::BACKGROUND);
pub const FIELD: COLORREF = palette(crate::design::FIELD);
pub const BUTTON: COLORREF = palette(crate::design::BUTTON);
pub const ACTIVE: COLORREF = palette(crate::design::ACTIVE);
pub const HOVER: COLORREF = palette(crate::design::HOVER);
pub const BORDER: COLORREF = palette(crate::design::BORDER);
pub const FOREGROUND: COLORREF = palette(crate::design::FOREGROUND);
pub const MUTED: COLORREF = palette(crate::design::MUTED);
pub const BLUE: COLORREF = palette(crate::design::BLUE);
pub const AMBER: COLORREF = palette(crate::design::AMBER);
pub const GREEN: COLORREF = palette(crate::design::GREEN);
pub const GRID: COLORREF = palette(crate::design::GRID);
pub const DANGER: COLORREF = palette(crate::design::DANGER);
pub const DANGER_BG: COLORREF = palette(crate::design::DANGER_BG);
pub const WARNING_BG: COLORREF = palette(crate::design::WARNING_BG);
pub const fn series_color(index: usize) -> COLORREF {
    if matches!(index, 1 | 4 | 6 | 7 | 9) {
        AMBER
    } else {
        BLUE
    }
}

pub struct Fonts(Vec<HANDLE>);
impl Fonts {
    pub fn new() -> Self {
        let mut handles = Vec::new();
        for bytes in [
            crate::design::LATIN_FONT,
            crate::design::CJK_SC_FONT,
            crate::design::CJK_JP_FONT,
        ] {
            let mut count = 0;
            let handle = unsafe {
                AddFontMemResourceEx(
                    bytes.as_ptr().cast(),
                    bytes.len() as u32,
                    None,
                    &raw mut count,
                )
            };
            if !handle.is_invalid() {
                handles.push(handle);
            }
        }
        Self(handles)
    }
    pub fn font(&self, size: i32, dpi: i32, language: &str) -> HFONT {
        let face = match language {
            "zh" => "Stutter Watch UI CJK SC",
            "ja" => "Stutter Watch UI CJK JP",
            _ => "Noto Sans",
        };
        unsafe {
            CreateFontW(
                -size * dpi / 96,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                DEFAULT_PITCH.0 as u32,
                windows::core::PCWSTR(crate::collectors::pdh::wide(face).as_ptr()),
            )
        }
    }
}
impl Drop for Fonts {
    fn drop(&mut self) {
        for handle in self.0.drain(..) {
            unsafe {
                let _ = RemoveFontMemResourceEx(handle);
            }
        }
    }
}

#[cfg(test)]
mod font_tests {
    use super::*;
    #[test]
    fn desktop_uses_the_bundled_family_without_a_system_installation() {
        let fonts = Fonts::new();
        unsafe {
            let dc = CreateCompatibleDC(None);
            for language in ["en", "uk", "zh", "ja"] {
                let font = fonts.font(crate::design::BODY_SIZE, 96, language);
                let old = SelectObject(dc, HGDIOBJ(font.0));
                let mut face = [0u16; 64];
                let len = GetTextFaceW(dc, Some(&mut face));
                assert!(len > 1);
                let face = String::from_utf16_lossy(&face[..len as usize - 1]);
                assert!(
                    face.starts_with("Noto Sans") || face.starts_with("Stutter Watch UI CJK"),
                    "Unexpected fallback: {face}"
                );
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(font.0));
            }
            let _ = DeleteDC(dc);
        }
    }
}

pub unsafe fn window_icon(hwnd: HWND) {
    unsafe {
        let instance = HINSTANCE(
            windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                .unwrap_or_default()
                .0,
        );
        let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as i32;
        for (kind, size) in [(ICON_SMALL, 16), (ICON_BIG, 32)] {
            if let Ok(icon) = LoadImageW(
                Some(instance),
                windows::core::PCWSTR(std::ptr::without_provenance(1)),
                IMAGE_ICON,
                size * dpi / 96,
                size * dpi / 96,
                LR_SHARED,
            ) {
                SendMessageW(
                    hwnd,
                    WM_SETICON,
                    Some(WPARAM(kind as usize)),
                    Some(LPARAM(icon.0 as isize)),
                );
            }
        }
    }
}

pub struct Theme {
    pub background: HBRUSH,
    pub field: HBRUSH,
    button: HBRUSH,
    active: HBRUSH,
    hover: HBRUSH,
    border: HBRUSH,
}
impl Theme {
    pub fn new() -> Self {
        unsafe {
            Self {
                background: CreateSolidBrush(BACKGROUND),
                field: CreateSolidBrush(FIELD),
                button: CreateSolidBrush(BUTTON),
                active: CreateSolidBrush(ACTIVE),
                hover: CreateSolidBrush(HOVER),
                border: CreateSolidBrush(BORDER),
            }
        }
    }
    pub unsafe fn titlebar(&self, hwnd: HWND) {
        unsafe {
            let dark = 1i32;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const i32).cast(),
                4,
            );
            for (attribute, color) in [
                (DWMWA_CAPTION_COLOR, BACKGROUND),
                (DWMWA_TEXT_COLOR, FOREGROUND),
                (DWMWA_BORDER_COLOR, BORDER),
            ] {
                let _ =
                    DwmSetWindowAttribute(hwnd, attribute, (&color as *const COLORREF).cast(), 4);
            }
        }
    }
    pub unsafe fn attach(&self, hwnd: HWND, kind: Kind, font: HFONT) {
        unsafe {
            let heading = if matches!(kind, Kind::Preview) {
                let mut lf = LOGFONTW::default();
                GetObjectW(
                    HGDIOBJ(font.0),
                    std::mem::size_of::<LOGFONTW>() as i32,
                    Some((&mut lf as *mut LOGFONTW).cast()),
                );
                lf.lfWeight = 600;
                lf.lfHeight = lf.lfHeight * 16 / 14;
                CreateFontIndirectW(&lf)
            } else {
                HFONT::default()
            };
            let style = Box::new(ControlStyle {
                theme: self as *const _,
                kind,
                font,
                heading,
                buffer: None,
                active: false,
                hover: false,
            });
            let ptr = Box::into_raw(style);
            if !SetWindowSubclass(hwnd, Some(control_proc), 1, ptr as usize).as_bool() {
                drop(Box::from_raw(ptr));
            }
            let _ = SetWindowTheme(hwnd, w!(""), w!(""));
        }
    }
    pub unsafe fn combo_item(&self, item: &DRAWITEMSTRUCT, font: HFONT, dpi: i32) {
        unsafe {
            if item.itemID == u32::MAX {
                return;
            }
            let saved = SaveDC(item.hDC);
            SelectObject(item.hDC, HGDIOBJ(font.0));
            SetBkMode(item.hDC, TRANSPARENT);
            let selected = item.itemState.0 & ODS_SELECTED.0 != 0;
            FillRect(
                item.hDC,
                &item.rcItem,
                if selected { self.hover } else { self.field },
            );
            let mut r = item.rcItem;
            r.left += 10 * dpi / 96;
            r.right -= 8 * dpi / 96;
            let length = SendMessageW(
                item.hwndItem,
                CB_GETLBTEXTLEN,
                Some(WPARAM(item.itemID as usize)),
                None,
            )
            .0;
            if (0..4096).contains(&length) {
                let mut buffer = vec![0u16; length as usize + 1];
                SendMessageW(
                    item.hwndItem,
                    CB_GETLBTEXT,
                    Some(WPARAM(item.itemID as usize)),
                    Some(LPARAM(buffer.as_mut_ptr() as isize)),
                );
                SetTextColor(item.hDC, FOREGROUND);
                label(
                    item.hDC,
                    r,
                    &String::from_utf16_lossy(&buffer[..length as usize]),
                    DT_LEFT | DT_VCENTER,
                );
            }
            let _ = RestoreDC(item.hDC, saved);
        }
    }
}
impl Drop for Theme {
    fn drop(&mut self) {
        unsafe {
            for b in [
                self.background,
                self.field,
                self.button,
                self.active,
                self.hover,
                self.border,
            ] {
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Kind {
    Button,
    Checkbox,
    Combo,
    Preview,
}
struct ControlStyle {
    theme: *const Theme,
    kind: Kind,
    font: HFONT,
    heading: HFONT,
    buffer: Option<Buffer>,
    active: bool,
    hover: bool,
}
struct Buffer {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    width: i32,
    height: i32,
}
impl Buffer {
    unsafe fn new(target: HDC, width: i32, height: i32) -> Option<Self> {
        unsafe {
            let dc = CreateCompatibleDC(Some(target));
            if dc.is_invalid() {
                return None;
            }
            let bitmap = CreateCompatibleBitmap(target, width.max(1), height.max(1));
            if bitmap.is_invalid() {
                let _ = DeleteDC(dc);
                return None;
            }
            let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
            Some(Self {
                dc,
                bitmap,
                previous,
                width,
                height,
            })
        }
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}
impl Drop for ControlStyle {
    fn drop(&mut self) {
        if !self.heading.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.heading.0));
            }
        }
    }
}
pub unsafe fn font_scale(font: HFONT) -> f64 {
    unsafe {
        let mut lf = LOGFONTW::default();
        if GetObjectW(
            HGDIOBJ(font.0),
            std::mem::size_of::<LOGFONTW>() as i32,
            Some((&mut lf as *mut LOGFONTW).cast()),
        ) == 0
        {
            return 1.0;
        }
        (lf.lfHeight.abs() as f64 / crate::design::BODY_SIZE as f64).clamp(0.55, 3.0)
    }
}
pub fn preview_height(text: &str) -> i32 {
    let lines = text.lines().count().max(1) as i32;
    48 + lines.saturating_sub(1) * 18
}
pub unsafe fn preview_width(hwnd: HWND, font: HFONT, text: &str, _dpi: i32) -> i32 {
    unsafe {
        let k = font_scale(font);
        let dc = GetDC(Some(hwnd));
        let old = SelectObject(dc, HGDIOBJ(font.0));
        let mut measured = 0.0f64;
        for (i, line) in text.lines().enumerate() {
            let units: Vec<_> = line.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(dc, &units, &mut size);
            let logical_w = size.cx as f64 / k;
            measured = measured.max(if i == 0 {
                logical_w * 16.0 / 14.0 + 62.0
            } else {
                logical_w + 28.0
            });
        }
        SelectObject(dc, old);
        ReleaseDC(Some(hwnd), dc);
        ((measured.ceil() as i32) + 8).clamp(160, 420)
    }
}
pub unsafe fn set_active(hwnd: HWND, active: bool) {
    unsafe {
        let mut data = 0;
        if GetWindowSubclass(hwnd, Some(control_proc), 1, Some(&mut data)).as_bool() {
            let style = &mut *(data as *mut ControlStyle);
            if style.active != active {
                style.active = active;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
        }
    }
}
pub unsafe fn label(dc: HDC, mut rect: RECT, text: &str, format: DRAW_TEXT_FORMAT) {
    unsafe {
        let mut units: Vec<_> = text.encode_utf16().collect();
        DrawTextW(
            dc,
            &mut units,
            &mut rect,
            format | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
}
/// Draw single-line text, shrinking the font down to `8px` if needed so labels never clip.
pub unsafe fn label_fit(
    dc: HDC,
    rect: RECT,
    text: &str,
    base_font: HFONT,
    format: DRAW_TEXT_FORMAT,
) {
    unsafe {
        let avail_w = (rect.right - rect.left).max(1);
        let units: Vec<_> = text.encode_utf16().collect();
        let prev = SelectObject(dc, HGDIOBJ(base_font.0));
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &units, &mut sz);
        let mut temp_font = HFONT::default();
        if sz.cx > avail_w && !units.is_empty() {
            let mut lf = LOGFONTW::default();
            if GetObjectW(
                HGDIOBJ(base_font.0),
                std::mem::size_of::<LOGFONTW>() as i32,
                Some((&mut lf as *mut LOGFONTW).cast()),
            ) != 0
            {
                let start_h = lf.lfHeight.abs();
                let sign = if lf.lfHeight < 0 { -1 } else { 1 };
                for h in (8..start_h).rev() {
                    let mut scaled = lf;
                    scaled.lfHeight = h * sign;
                    let candidate = CreateFontIndirectW(&scaled);
                    if candidate.is_invalid() {
                        break;
                    }
                    let _ = SelectObject(dc, HGDIOBJ(candidate.0));
                    let _ = GetTextExtentPoint32W(dc, &units, &mut sz);
                    if !temp_font.is_invalid() {
                        let _ = DeleteObject(HGDIOBJ(temp_font.0));
                    }
                    temp_font = candidate;
                    if sz.cx <= avail_w {
                        break;
                    }
                }
            }
        }
        label(dc, rect, text, format);
        let _ = SelectObject(dc, prev);
        if !temp_font.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(temp_font.0));
        }
    }
}

unsafe fn paint_control(hwnd: HWND, style: &mut ControlStyle) {
    unsafe {
        let theme = &*style.theme;
        let mut ps = PAINTSTRUCT::default();
        let target = BeginPaint(hwnd, &mut ps);
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        if matches!(style.kind, Kind::Preview | Kind::Button | Kind::Checkbox)
            && style
                .buffer
                .as_ref()
                .is_none_or(|b| b.width != r.right || b.height != r.bottom)
        {
            style.buffer = Buffer::new(target, r.right, r.bottom);
        }
        let dc = style.buffer.as_ref().map(|b| b.dc).unwrap_or(target);
        let saved = SaveDC(dc);
        SelectObject(dc, HGDIOBJ(style.font.0));
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, FOREGROUND);
        let k = font_scale(style.font);
        let scale = |v: i32| ((v as f64) * k).round() as i32;
        let pad = scale(8).max(4);
        let count = GetWindowTextLengthW(hwnd).max(0) as usize;
        let mut title = vec![0u16; count + 1];
        let n = GetWindowTextW(hwnd, &mut title).max(0) as usize;
        let title = String::from_utf16_lossy(&title[..n]);
        match style.kind {
            Kind::Preview => {
                FillRect(dc, &r, theme.background);
                let pen = CreatePen(PS_SOLID, 1, BORDER);
                let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
                let old_brush = SelectObject(dc, HGDIOBJ(theme.field.0));
                let _ = RoundRect(
                    dc,
                    1,
                    1,
                    r.right - 1,
                    r.bottom - 1,
                    scale(8).max(4),
                    scale(8).max(4),
                );
                SelectObject(dc, old_brush);
                SelectObject(dc, old_pen);
                let _ = DeleteObject(HGDIOBJ(pen.0));
                let old_color = SetDCBrushColor(dc, BLUE);
                for (x, top) in [(14, 22), (21, 15), (28, 18)] {
                    FillRect(
                        dc,
                        &RECT {
                            left: scale(x),
                            top: scale(top),
                            right: scale(x + 4),
                            bottom: scale(30),
                        },
                        HBRUSH(GetStockObject(DC_BRUSH).0),
                    );
                }
                SetDCBrushColor(dc, old_color);
                let mut lines = title.lines();
                let heading_font = if !style.heading.is_invalid() {
                    style.heading
                } else {
                    style.font
                };
                label_fit(
                    dc,
                    RECT {
                        left: scale(44),
                        top: scale(9),
                        right: r.right - scale(12),
                        bottom: scale(34),
                    },
                    lines.next().unwrap_or(""),
                    heading_font,
                    DT_LEFT | DT_VCENTER,
                );
                for (i, line) in lines.enumerate() {
                    SetTextColor(
                        dc,
                        if line.contains("ms/") {
                            MUTED
                        } else {
                            FOREGROUND
                        },
                    );
                    let top = 38 + i as i32 * 18;
                    label_fit(
                        dc,
                        RECT {
                            left: scale(12),
                            top: scale(top),
                            right: r.right - scale(12),
                            bottom: scale(top + 18),
                        },
                        line,
                        style.font,
                        DT_LEFT | DT_VCENTER,
                    );
                }
            }
            Kind::Button => {
                let pressed =
                    SendMessageW(hwnd, BM_GETSTATE, None, None).0 as u32 & BST_PUSHED != 0;
                FillRect(dc, &r, theme.background);
                let fill = if style.active || pressed {
                    theme.active
                } else if style.hover {
                    theme.hover
                } else {
                    theme.button
                };
                let pen = CreatePen(PS_SOLID, 1, if style.active { BLUE } else { BORDER });
                let old_pen = SelectObject(dc, HGDIOBJ(pen.0));
                let old_brush = SelectObject(dc, HGDIOBJ(fill.0));
                let radius = scale(6).max(4);
                let _ = RoundRect(dc, 0, 0, r.right, r.bottom, radius, radius);
                SelectObject(dc, old_brush);
                SelectObject(dc, old_pen);
                let _ = DeleteObject(HGDIOBJ(pen.0));
                if style.active {
                    let line = RECT {
                        left: r.left + radius / 2,
                        top: r.bottom - scale(3).max(2),
                        right: r.right - radius / 2,
                        bottom: r.bottom - 1,
                    };
                    let old = SetDCBrushColor(dc, BLUE);
                    FillRect(dc, &line, HBRUSH(GetStockObject(DC_BRUSH).0));
                    SetDCBrushColor(dc, old);
                }
                let mut text = r;
                text.left += pad;
                text.right -= pad;
                label_fit(dc, text, &title, style.font, DT_CENTER | DT_VCENTER);
            }
            Kind::Checkbox => {
                FillRect(dc, &r, theme.background);
                let size = scale(14).max(10);
                let y = (r.bottom - size) / 2;
                let box_rect = RECT {
                    left: 0,
                    top: y,
                    right: size,
                    bottom: y + size,
                };
                let checked = SendMessageW(hwnd, BM_GETCHECK, None, None).0 == 1;
                FillRect(
                    dc,
                    &box_rect,
                    if checked { theme.hover } else { theme.field },
                );
                FrameRect(dc, &box_rect, theme.border);
                if checked {
                    let pen = CreatePen(PS_SOLID, scale(2).max(1), BLUE);
                    let old = SelectObject(dc, HGDIOBJ(pen.0));
                    let _ = MoveToEx(dc, box_rect.left + size / 5, y + size / 2, None);
                    let _ = LineTo(dc, box_rect.left + size * 2 / 5, y + size * 3 / 4);
                    let _ = LineTo(dc, box_rect.left + size * 4 / 5, y + size / 4);
                    SelectObject(dc, old);
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
                let mut text = r;
                text.left = box_rect.right + scale(5).max(3);
                let id = GetDlgCtrlID(hwnd);
                if (400..=409).contains(&id) {
                    SetTextColor(dc, series_color((id - 400) as usize));
                }
                label_fit(dc, text, &title, style.font, DT_LEFT | DT_VCENTER);
            }
            Kind::Combo => {
                FillRect(dc, &r, theme.field);
                FrameRect(dc, &r, theme.border);
                let mut text = r;
                text.left += pad;
                text.right -= scale(24).max(18);
                label_fit(dc, text, &title, style.font, DT_LEFT | DT_VCENTER);
                let x = r.right - scale(13).max(10);
                let y = r.bottom / 2;
                let pen = CreatePen(PS_SOLID, 1, MUTED);
                let old = SelectObject(dc, HGDIOBJ(pen.0));
                let _ = MoveToEx(dc, x - 4, y - 2, None);
                let _ = LineTo(dc, x, y + 2);
                let _ = LineTo(dc, x + 4, y - 2);
                SelectObject(dc, old);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
        let keyboard_focus = GetFocus() == hwnd
            && SendMessageW(hwnd, WM_QUERYUISTATE, None, None).0 as u32 & UISF_HIDEFOCUS == 0;
        if keyboard_focus {
            let brush = CreateSolidBrush(BLUE);
            FrameRect(dc, &r, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
        let _ = RestoreDC(dc, saved);
        if dc != target {
            let _ = BitBlt(target, 0, 0, r.right, r.bottom, Some(dc), 0, 0, SRCCOPY);
        }
        let _ = EndPaint(hwnd, &ps);
    }
}
unsafe extern "system" fn control_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let ptr = data as *mut ControlStyle;
        match message {
            WM_SETTEXT if matches!((*ptr).kind, Kind::Preview) => {
                // Store the caption without STATIC's immediate unbuffered repaint.
                let result = DefWindowProcW(hwnd, message, wp, lp);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return result;
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(control_proc), 1);
                drop(Box::from_raw(ptr));
                return DefSubclassProc(hwnd, message, wp, lp);
            }
            WM_SETFONT => {
                (*ptr).font = HFONT(wp.0 as *mut _);
                (*ptr).buffer = None;
                if !(*ptr).heading.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ((*ptr).heading.0));
                    let mut lf = LOGFONTW::default();
                    GetObjectW(
                        HGDIOBJ((*ptr).font.0),
                        std::mem::size_of::<LOGFONTW>() as i32,
                        Some((&mut lf as *mut LOGFONTW).cast()),
                    );
                    lf.lfWeight = 600;
                    lf.lfHeight = lf.lfHeight * 16 / 14;
                    (*ptr).heading = CreateFontIndirectW(&lf);
                }
            }
            WM_PAINT => {
                paint_control(hwnd, &mut *ptr);
                return LRESULT(0);
            }
            WM_SHOWWINDOW if wp.0 == 0 => {
                (*ptr).buffer = None;
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEMOVE => {
                if !(*ptr).hover {
                    (*ptr).hover = true;
                    let mut tracking = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        ..Default::default()
                    };
                    let _ = TrackMouseEvent(&mut tracking);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_MOUSELEAVE => {
                (*ptr).hover = false;
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            _ => {}
        }
        let result = DefSubclassProc(hwnd, message, wp, lp);
        if matches!(
            message,
            WM_SETFOCUS
                | WM_KILLFOCUS
                | WM_LBUTTONDOWN
                | WM_LBUTTONUP
                | BM_SETCHECK
                | BM_SETSTATE
                | CB_SETCURSEL
                | WM_SETTEXT
                | WM_ENABLE
                | WM_UPDATEUISTATE
        ) {
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
        }
        result
    }
}

const TBM_GETPOS: u32 = WM_USER;
const TBM_SETPOS: u32 = WM_USER + 5;
const TBM_SETRANGE: u32 = WM_USER + 6;
const TB_THUMBPOSITION: u32 = 4;
const TB_THUMBTRACK: u32 = 5;
const TB_ENDTRACK: u32 = 8;

struct SliderState {
    min: i32,
    max: i32,
    pos: i32,
    hover: bool,
    dragging: bool,
    buffer: Option<Buffer>,
}

/// Replace the bright native Win32 trackbar painting with a double-buffered dark slider.
pub unsafe fn attach_slider(hwnd: HWND, min: i32, max: i32, pos: i32) {
    unsafe {
        let state = Box::new(SliderState {
            min,
            max: max.max(min + 1),
            pos: pos.clamp(min, max.max(min + 1)),
            hover: false,
            dragging: false,
            buffer: None,
        });
        let ptr = Box::into_raw(state);
        if !SetWindowSubclass(hwnd, Some(slider_proc), 2, ptr as usize).as_bool() {
            drop(Box::from_raw(ptr));
        }
        let _ = SetWindowTheme(hwnd, w!(""), w!(""));
    }
}

fn slider_pos_from_x(x: i32, width: i32, min: i32, max: i32) -> i32 {
    let pad = 8;
    let span = (width - 2 * pad).max(1);
    let frac = ((x - pad) as f64 / span as f64).clamp(0.0, 1.0);
    (min as f64 + frac * (max - min) as f64).round() as i32
}

unsafe fn slider_notify_parent(hwnd: HWND, code: u32) {
    unsafe {
        if let Ok(parent) = GetParent(hwnd) {
            let _ = SendMessageW(
                parent,
                WM_HSCROLL,
                Some(WPARAM(code as usize)),
                Some(LPARAM(hwnd.0 as isize)),
            );
        }
    }
}

unsafe extern "system" fn slider_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let s = &mut *(data as *mut SliderState);
        match message {
            TBM_GETPOS => return LRESULT(s.pos as isize),
            TBM_SETPOS => {
                let next = (lp.0 as i32).clamp(s.min, s.max);
                if next != s.pos {
                    s.pos = next;
                    if wp.0 != 0 {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                return LRESULT(0);
            }
            TBM_SETRANGE => {
                let min = (lp.0 & 0xffff) as i16 as i32;
                let max = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                s.min = min;
                s.max = max.max(min + 1);
                s.pos = s.pos.clamp(s.min, s.max);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let target = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                if s.buffer
                    .as_ref()
                    .is_none_or(|b| b.width != r.right || b.height != r.bottom)
                {
                    s.buffer = Buffer::new(target, r.right, r.bottom);
                }
                let dc = s.buffer.as_ref().map(|b| b.dc).unwrap_or(target);
                let bg = CreateSolidBrush(BACKGROUND);
                FillRect(dc, &r, bg);
                let _ = DeleteObject(HGDIOBJ(bg.0));

                let pad = 8;
                let track_h = 4;
                let cy = r.bottom / 2;
                let track_l = pad;
                let track_r = (r.right - pad).max(track_l + 4);
                let track_rect = RECT {
                    left: track_l,
                    top: cy - track_h / 2,
                    right: track_r,
                    bottom: cy + track_h / 2,
                };
                let tb = CreateSolidBrush(FIELD);
                let tp = CreatePen(PS_SOLID, 1, BORDER);
                let old_b = SelectObject(dc, HGDIOBJ(tb.0));
                let old_p = SelectObject(dc, HGDIOBJ(tp.0));
                let _ = RoundRect(
                    dc,
                    track_rect.left,
                    track_rect.top,
                    track_rect.right,
                    track_rect.bottom,
                    track_h,
                    track_h,
                );
                SelectObject(dc, old_b);
                SelectObject(dc, old_p);
                let _ = DeleteObject(HGDIOBJ(tb.0));
                let _ = DeleteObject(HGDIOBJ(tp.0));

                let frac = ((s.pos - s.min) as f64 / (s.max - s.min).max(1) as f64).clamp(0.0, 1.0);
                let thumb_x = track_l + ((track_r - track_l) as f64 * frac).round() as i32;

                let active_color = if s.dragging || s.hover {
                    rgb(0x88, 0xba, 0xf2)
                } else {
                    BLUE
                };
                if thumb_x > track_l {
                    let ab = CreateSolidBrush(active_color);
                    let ap = CreatePen(PS_SOLID, 1, active_color);
                    let old_b = SelectObject(dc, HGDIOBJ(ab.0));
                    let old_p = SelectObject(dc, HGDIOBJ(ap.0));
                    let _ = RoundRect(
                        dc,
                        track_l,
                        track_rect.top,
                        thumb_x,
                        track_rect.bottom,
                        track_h,
                        track_h,
                    );
                    SelectObject(dc, old_b);
                    SelectObject(dc, old_p);
                    let _ = DeleteObject(HGDIOBJ(ab.0));
                    let _ = DeleteObject(HGDIOBJ(ap.0));
                }

                let radius = if s.dragging { 7 } else { 6 };
                let thb = CreateSolidBrush(active_color);
                let thp = CreatePen(PS_SOLID, 1, BACKGROUND);
                let old_b = SelectObject(dc, HGDIOBJ(thb.0));
                let old_p = SelectObject(dc, HGDIOBJ(thp.0));
                let _ = Ellipse(
                    dc,
                    thumb_x - radius,
                    cy - radius,
                    thumb_x + radius,
                    cy + radius,
                );
                SelectObject(dc, old_b);
                SelectObject(dc, old_p);
                let _ = DeleteObject(HGDIOBJ(thb.0));
                let _ = DeleteObject(HGDIOBJ(thp.0));

                if dc != target {
                    let _ = BitBlt(target, 0, 0, r.right, r.bottom, Some(dc), 0, 0, SRCCOPY);
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let x = (lp.0 & 0xffff) as i16 as i32;
                s.dragging = true;
                let _ = SetFocus(Some(hwnd));
                SetCapture(hwnd);
                let next = slider_pos_from_x(x, r.right, s.min, s.max);
                if next != s.pos {
                    s.pos = next;
                    slider_notify_parent(hwnd, TB_THUMBTRACK);
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            WM_MOUSEMOVE => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let x = (lp.0 & 0xffff) as i16 as i32;
                if s.dragging {
                    let next = slider_pos_from_x(x, r.right, s.min, s.max);
                    if next != s.pos {
                        s.pos = next;
                        slider_notify_parent(hwnd, TB_THUMBTRACK);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return LRESULT(0);
                }
                if !s.hover {
                    s.hover = true;
                    let mut tracking = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        ..Default::default()
                    };
                    let _ = TrackMouseEvent(&mut tracking);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_MOUSELEAVE => {
                if s.hover {
                    s.hover = false;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_LBUTTONUP if s.dragging => {
                s.dragging = false;
                let _ = ReleaseCapture();
                slider_notify_parent(hwnd, TB_ENDTRACK);
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            WM_KEYDOWN => {
                let step = ((s.max - s.min) / 25).max(1);
                let next = match wp.0 as u16 {
                    x if x == VK_LEFT.0 || x == VK_DOWN.0 => s.pos - 1,
                    x if x == VK_RIGHT.0 || x == VK_UP.0 => s.pos + 1,
                    x if x == VK_PRIOR.0 => s.pos + step,
                    x if x == VK_NEXT.0 => s.pos - step,
                    x if x == VK_HOME.0 => s.min,
                    x if x == VK_END.0 => s.max,
                    _ => return DefSubclassProc(hwnd, message, wp, lp),
                }
                .clamp(s.min, s.max);
                if next != s.pos {
                    s.pos = next;
                    slider_notify_parent(hwnd, TB_THUMBPOSITION);
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                return LRESULT(0);
            }
            WM_SHOWWINDOW if wp.0 == 0 => {
                s.buffer = None;
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(slider_proc), 2);
                drop(Box::from_raw(data as *mut SliderState));
                return DefSubclassProc(hwnd, message, wp, lp);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, message, wp, lp)
    }
}

struct DarkScrollState {
    target: HWND,
    is_edit: bool,
    dragging: bool,
    drag_offset: i32,
    hover: bool,
}

const DARK_SCROLL_W: i32 = 10;

fn dark_scroll_send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
    unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))).0 }
}

unsafe fn dark_scroll_metrics(target: HWND, is_edit: bool, bar_h: i32) -> Option<(RECT, i32, i32)> {
    unsafe {
        let mut tr = RECT::default();
        let _ = GetClientRect(target, &mut tr);
        let (count, visible, top) = if is_edit {
            let dc = GetDC(Some(target));
            let font = HFONT(dark_scroll_send(target, WM_GETFONT, 0, 0) as *mut _);
            let old = SelectObject(dc, HGDIOBJ(font.0));
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(dc, &mut tm);
            SelectObject(dc, old);
            ReleaseDC(Some(target), dc);
            let line_h = (tm.tmHeight + tm.tmExternalLeading).max(1);
            let lines = dark_scroll_send(target, EM_GETLINECOUNT, 0, 0) as i32;
            let vis = (tr.bottom / line_h).max(1);
            let first = dark_scroll_send(target, EM_GETFIRSTVISIBLELINE, 0, 0) as i32;
            (lines, vis, first)
        } else {
            let c = dark_scroll_send(target, LB_GETCOUNT, 0, 0) as i32;
            let ih = (dark_scroll_send(target, LB_GETITEMHEIGHT, 0, 0) as i32).max(1);
            let vis = (tr.bottom / ih).max(1);
            let first = dark_scroll_send(target, LB_GETTOPINDEX, 0, 0) as i32;
            (c, vis, first)
        };
        let max_top = (count - visible).max(0);
        if max_top <= 0 {
            return None;
        }
        let clamped = top.clamp(0, max_top);
        let track_h = (bar_h - 4).max(16);
        let ratio = (visible as f64 / count.max(1) as f64).clamp(0.12, 1.0);
        let thumb_h = ((track_h as f64 * ratio).round() as i32).max(24);
        let travel = (track_h - thumb_h).max(0);
        let frac = clamped as f64 / max_top.max(1) as f64;
        let y = 2 + (travel as f64 * frac).round() as i32;
        Some((
            RECT {
                left: 1,
                top: y,
                right: DARK_SCROLL_W - 1,
                bottom: y + thumb_h,
            },
            max_top,
            travel,
        ))
    }
}

unsafe fn sync_dark_scrollbar(bar: HWND, target: HWND, is_edit: bool) {
    unsafe {
        if bar.is_invalid() || target.is_invalid() {
            return;
        }
        let Ok(owner) = GetParent(bar) else {
            return;
        };
        let mut r = RECT::default();
        if GetWindowRect(target, &mut r).is_err() {
            return;
        }
        let mut tl = POINT {
            x: r.left,
            y: r.top,
        };
        let mut br = POINT {
            x: r.right,
            y: r.bottom,
        };
        let _ = ScreenToClient(owner, &mut tl);
        let _ = ScreenToClient(owner, &mut br);
        let bar_h = (br.y - tl.y).max(1);
        let visible = IsWindowVisible(target).as_bool()
            && dark_scroll_metrics(target, is_edit, bar_h).is_some();
        let _ = SetWindowPos(
            bar,
            Some(HWND_TOP),
            (br.x - DARK_SCROLL_W - 1).max(tl.x),
            tl.y + 1,
            DARK_SCROLL_W,
            (bar_h - 2).max(1),
            SWP_NOACTIVATE
                | if visible {
                    SWP_SHOWWINDOW
                } else {
                    SWP_HIDEWINDOW
                },
        );
        if visible {
            let _ = InvalidateRect(Some(bar), None, false);
        }
    }
}

unsafe extern "system" fn dark_scroll_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut DarkScrollState;
        let Some(s) = ptr.as_mut() else {
            return DefWindowProcW(hwnd, message, wp, lp);
        };
        match message {
            WM_ERASEBKGND => return LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let tb = CreateSolidBrush(FIELD);
                FillRect(dc, &r, tb);
                let _ = DeleteObject(HGDIOBJ(tb.0));
                if let Some((thumb, _, _)) = dark_scroll_metrics(s.target, s.is_edit, r.bottom) {
                    let col = if s.dragging || s.hover { BLUE } else { BORDER };
                    let brush = CreateSolidBrush(col);
                    let pen = CreatePen(PS_SOLID, 1, col);
                    let ob = SelectObject(dc, HGDIOBJ(brush.0));
                    let op = SelectObject(dc, HGDIOBJ(pen.0));
                    let _ = RoundRect(dc, thumb.left, thumb.top, thumb.right, thumb.bottom, 6, 6);
                    SelectObject(dc, ob);
                    SelectObject(dc, op);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                    let _ = DeleteObject(HGDIOBJ(pen.0));
                }
                let _ = EndPaint(hwnd, &ps);
                return LRESULT(0);
            }
            WM_LBUTTONDOWN => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if let Some((thumb, max_top, travel)) =
                    dark_scroll_metrics(s.target, s.is_edit, r.bottom)
                {
                    if y >= thumb.top && y <= thumb.bottom {
                        s.dragging = true;
                        s.drag_offset = y - thumb.top;
                        SetCapture(hwnd);
                    } else if travel > 0 {
                        let thumb_h = thumb.bottom - thumb.top;
                        let target_y = (y - thumb_h / 2 - 2).clamp(0, travel);
                        let next =
                            ((target_y as f64 / travel as f64) * max_top as f64).round() as i32;
                        apply_dark_scroll(s.target, s.is_edit, next);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                    return LRESULT(0);
                }
            }
            WM_MOUSEMOVE => {
                let mut r = RECT::default();
                let _ = GetClientRect(hwnd, &mut r);
                let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
                if s.dragging {
                    if let Some((_, max_top, travel)) =
                        dark_scroll_metrics(s.target, s.is_edit, r.bottom)
                        && travel > 0
                    {
                        let target_y = (y - s.drag_offset - 2).clamp(0, travel);
                        let next =
                            ((target_y as f64 / travel as f64) * max_top as f64).round() as i32;
                        apply_dark_scroll(s.target, s.is_edit, next);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    return LRESULT(0);
                }
                let hover = dark_scroll_metrics(s.target, s.is_edit, r.bottom)
                    .is_some_and(|(t, _, _)| y >= t.top && y <= t.bottom);
                if hover != s.hover {
                    s.hover = hover;
                    if hover {
                        let mut tracking = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            ..Default::default()
                        };
                        let _ = TrackMouseEvent(&mut tracking);
                    }
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_MOUSELEAVE => {
                if s.hover {
                    s.hover = false;
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONUP if s.dragging => {
                s.dragging = false;
                let _ = ReleaseCapture();
                let _ = InvalidateRect(Some(hwnd), None, false);
                return LRESULT(0);
            }
            WM_MOUSEWHEEL => {
                let res = SendMessageW(s.target, message, Some(wp), Some(lp));
                let _ = InvalidateRect(Some(hwnd), None, false);
                return res;
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ptr));
                return DefWindowProcW(hwnd, message, wp, lp);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}

fn apply_dark_scroll(target: HWND, is_edit: bool, next_top: i32) {
    if is_edit {
        let current = dark_scroll_send(target, EM_GETFIRSTVISIBLELINE, 0, 0) as i32;
        if next_top != current {
            dark_scroll_send(target, EM_LINESCROLL, 0, (next_top - current) as isize);
        }
    } else {
        dark_scroll_send(target, LB_SETTOPINDEX, next_top.max(0) as usize, 0);
    }
}

unsafe extern "system" fn dark_scroll_target_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let packed = data;
        let is_edit = (packed & 1) != 0;
        let bar = HWND((packed & !1) as *mut _);
        if message == WM_MOUSEWHEEL {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            let lines = if delta > 0 { -3 } else { 3 };
            let mut br = RECT::default();
            let _ = GetClientRect(bar, &mut br);
            if let Some((_, max_top, _)) = dark_scroll_metrics(hwnd, is_edit, br.bottom.max(24))
                && max_top > 0
            {
                let first = if is_edit {
                    dark_scroll_send(hwnd, EM_GETFIRSTVISIBLELINE, 0, 0) as i32
                } else {
                    dark_scroll_send(hwnd, LB_GETTOPINDEX, 0, 0) as i32
                };
                let next = (first + lines).clamp(0, max_top);
                apply_dark_scroll(hwnd, is_edit, next);
                sync_dark_scrollbar(bar, hwnd, is_edit);
                let _ = InvalidateRect(Some(bar), None, false);
                return LRESULT(0);
            }
        }
        let res = DefSubclassProc(hwnd, message, wp, lp);
        if matches!(
            message,
            WM_WINDOWPOSCHANGED
                | WM_SIZE
                | WM_SHOWWINDOW
                | WM_MOUSEWHEEL
                | WM_KEYDOWN
                | WM_SETTEXT
                | WM_SETFONT
                | LB_ADDSTRING
                | LB_DELETESTRING
                | LB_RESETCONTENT
                | LB_SETCURSEL
                | LB_SETTOPINDEX
                | EM_LINESCROLL
        ) {
            sync_dark_scrollbar(bar, hwnd, is_edit);
        } else if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(dark_scroll_target_proc), 4);
        }
        res
    }
}

/// Attach a sleek auto-hiding dark vertical scrollbar overlaid on the right edge
/// of a Win32 `LISTBOX` (`is_edit = false`) or multiline `EDIT` (`is_edit = true`).
pub unsafe fn attach_dark_scrollbar(owner: HWND, target: HWND, is_edit: bool) -> HWND {
    unsafe {
        let instance = HINSTANCE(
            windows::Win32::System::LibraryLoader::GetModuleHandleW(None)
                .unwrap_or_default()
                .0,
        );
        let class = w!("stutter-watch-dark-scroll");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(dark_scroll_proc),
            hInstance: instance,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        });
        let state = Box::new(DarkScrollState {
            target,
            is_edit,
            dragging: false,
            drag_offset: 0,
            hover: false,
        });
        let Ok(bar) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            w!(""),
            WS_CHILD | WS_CLIPSIBLINGS,
            0,
            0,
            DARK_SCROLL_W,
            40,
            Some(owner),
            None,
            Some(instance),
            None,
        ) else {
            drop(state);
            return HWND::default();
        };
        SetWindowLongPtrW(bar, GWLP_USERDATA, Box::into_raw(state) as isize);
        let packed = (bar.0 as usize) | usize::from(is_edit);
        let _ = SetWindowSubclass(target, Some(dark_scroll_target_proc), 4, packed);
        sync_dark_scrollbar(bar, target, is_edit);
        bar
    }
}
