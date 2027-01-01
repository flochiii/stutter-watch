//! Shared visual specification for the Windows and Linux desktop renderers.
pub const BACKGROUND: [u8; 3] = [25, 28, 33];
pub const FIELD: [u8; 3] = [31, 35, 41];
pub const BUTTON: [u8; 3] = [43, 48, 56];
pub const ACTIVE: [u8; 3] = [14, 18, 24];
pub const HOVER: [u8; 3] = [54, 61, 71];
pub const BORDER: [u8; 3] = [64, 72, 84];
pub const FOREGROUND: [u8; 3] = [226, 231, 239];
pub const MUTED: [u8; 3] = [156, 167, 183];
pub const BLUE: [u8; 3] = [125, 173, 245];
pub const AMBER: [u8; 3] = [223, 176, 105];
pub const GREEN: [u8; 3] = [114, 188, 150];
pub const GRID: [u8; 3] = [49, 55, 65];
pub const DANGER: [u8; 3] = [244, 115, 122];
pub const DANGER_BG: [u8; 3] = [58, 30, 36];
pub const WARNING_BG: [u8; 3] = [51, 43, 29];
pub const MARGIN: i32 = 18;
pub const GAP: i32 = 8;
pub const NAV_WIDTH: i32 = 112;
pub const NAV_HEIGHT: i32 = 32;
pub const ACTION_MIN_WIDTHS: [f32; 3] = [102.0, 102.0, 70.0];
pub const CHART_GAP: f32 = 12.0;
pub const CHART_HEADER: i32 = 58;
pub const LIVE_TOP: i32 = 76;
pub const BODY_SIZE: i32 = 14;
pub const SMALL_SIZE: i32 = 10;
pub const DEFAULT_WIDTH: i32 = 960;
pub const DEFAULT_HEIGHT: i32 = 680;
pub const MIN_WIDTH: i32 = 640;
pub const MIN_HEIGHT: i32 = 460;
pub const FOOTER_SPACE: f32 = 54.0;
pub const LATIN_FONT: &[u8] = include_bytes!("../assets/fonts/NotoSans-Regular.ttf");
pub const CJK_SC_FONT: &[u8] = include_bytes!("../assets/fonts/ui-cjk-sc.otf");
pub const CJK_JP_FONT: &[u8] = include_bytes!("../assets/fonts/ui-cjk-jp.otf");

/// Compute a responsive UI scale factor from display DPI and window size.
/// Shrinks fonts, padding, and control heights proportionally (~15–22% more compact
/// than the legacy 1.0x layout) so the whole interface scales together without clipping.
pub fn ui_scale(dpi: i32, client_width_px: i32, client_height_px: i32) -> f64 {
    let dpi_k = dpi.max(96) as f64 / 96.0;
    let lw = (client_width_px.max(320) as f64) / dpi_k;
    let lh = (client_height_px.max(240) as f64) / dpi_k;
    let w_k = (lw / 1080.0).clamp(0.76, 1.0);
    let h_k = (lh / 740.0).clamp(0.76, 1.0);
    let adapt = (w_k.min(h_k) * 0.88).clamp(0.72, 0.90);
    (dpi_k * adapt).max(0.7)
}

pub fn action_width(text_width: f32, minimum: f32) -> f32 {
    (text_width + 24.0).ceil().max(minimum)
}

pub fn chart_size(width: f32, height: f32, rows: usize) -> (f32, f32) {
    (
        (width - CHART_GAP) / 2.0,
        (height - FOOTER_SPACE - CHART_GAP * rows.saturating_sub(1) as f32) / rows.max(1) as f32,
    )
}
