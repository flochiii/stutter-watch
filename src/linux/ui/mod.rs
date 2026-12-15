use super::*;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Stroke, Vec2};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use stutter_watch::design;
use stutter_watch::i18n::{LANGUAGE_NAMES, LANGUAGES, Text};
mod state;
mod views;
mod widgets;
#[path = "../workbench_ui.rs"]
mod workbench_ui;

use widgets::*;

const COLORS: [Color32; 3] = [
    color(design::BLUE),
    color(design::AMBER),
    color(design::GREEN),
];

const fn color(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

pub fn run(path: &Path) -> Result<()> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(runtime(path)?.with_extension("gui.lock"))?;
    if lock.try_lock().is_err() {
        return open_panel(path);
    }
    let endpoint = socket(path, true)?;
    if endpoint.exists() {
        std::fs::remove_file(&endpoint)?;
    }
    let listener = std::os::unix::net::UnixListener::bind(&endpoint)?;
    listener.set_nonblocking(true)?;
    let config = Config::load(path)?;
    let mut rgba = vec![0; 32 * 32 * 4];
    for (left, height) in [(5, 12), (14, 20), (23, 27)] {
        for x in left..left + 5 {
            for y in 30 - height..30 {
                rgba[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4].copy_from_slice(&[106, 158, 216, 255]);
            }
        }
    }
    let file = path.to_path_buf();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 800.0])
            .with_min_inner_size([900.0, 680.0])
            .with_app_id("io.github.flochiii.StutterWatch")
            .with_icon(egui::IconData {
                rgba,
                width: 32,
                height: 32,
            }),
        ..Default::default()
    };
    eframe::run_native(
        stutter_watch::branding::NAME,
        options,
        Box::new(move |cc| {
            let mut visuals = egui::Visuals::dark();
            visuals.panel_fill = color(design::BACKGROUND);
            visuals.window_fill = visuals.panel_fill;
            visuals.override_text_color = Some(color(design::FOREGROUND));
            visuals.selection.bg_fill = Color32::from_rgb(35, 53, 77);
            visuals.widgets.inactive.weak_bg_fill = color(design::BUTTON);
            visuals.widgets.inactive.bg_fill = color(design::FIELD);
            visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, color(design::BORDER));
            visuals.widgets.hovered.weak_bg_fill = color(design::HOVER);
            visuals.widgets.active.weak_bg_fill = color(design::ACTIVE);
            for widget in [
                &mut visuals.widgets.inactive,
                &mut visuals.widgets.hovered,
                &mut visuals.widgets.active,
            ] {
                widget.corner_radius = egui::CornerRadius::same(1);
            }
            cc.egui_ctx.set_visuals(visuals);
            cc.egui_ctx.style_mut_of(egui::Theme::Dark, |style| {
                style.spacing.item_spacing = Vec2::splat(design::GAP as f32);
                style.spacing.button_padding = Vec2::new(12.0, 6.0);
                style.text_styles.insert(
                    egui::TextStyle::Body,
                    FontId::proportional(design::BODY_SIZE as f32),
                );
                style.text_styles.insert(
                    egui::TextStyle::Button,
                    FontId::proportional(design::BODY_SIZE as f32),
                );
            });
            let mut fonts = egui::FontDefinitions::empty();
            fonts.font_data.insert(
                "noto-sans".into(),
                Arc::new(egui::FontData::from_static(design::LATIN_FONT)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("noto-sans".into());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("noto-sans".into());
            for (name, bytes) in [
                ("cjk-sc", design::CJK_SC_FONT),
                ("cjk-jp", design::CJK_JP_FONT),
            ] {
                fonts
                    .font_data
                    .insert(name.into(), Arc::new(egui::FontData::from_static(bytes)));
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    fonts.families.entry(family).or_default().push(name.into());
                }
            }
            cc.egui_ctx.set_fonts(fonts);
            let data = Arc::new(Mutex::new(None));
            let error = Arc::new(Mutex::new(String::new()));
            let alive = Arc::new(AtomicBool::new(true));
            let state = data.clone();
            let errors = error.clone();
            let running = alive.clone();
            let config_path = file.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                let mut since = 0;
                let mut points = std::collections::VecDeque::new();
                while running.load(Ordering::Relaxed) {
                    match rpc(&config_path, &format!("snapshot {since}")) {
                        Ok(value) => match serde_json::from_value::<Snapshot>(value) {
                            Ok(mut snapshot) => {
                                for point in snapshot.points.drain(..) {
                                    since = since.max(point.ts);
                                    points.push_back(point);
                                }
                                while points.len() > 6002
                                    || points
                                        .front()
                                        .is_some_and(|p| p.ts < now_ms().saturating_sub(600_000))
                                {
                                    points.pop_front();
                                }
                                snapshot.points = points.iter().cloned().collect();
                                *state.lock().unwrap_or_else(|p| p.into_inner()) = Some(snapshot);
                                errors.lock().unwrap_or_else(|p| p.into_inner()).clear();
                            }
                            Err(e) => {
                                *errors.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string()
                            }
                        },
                        Err(e) => *errors.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string(),
                    };
                    ctx.request_repaint();
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            let running = alive.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                while running.load(Ordering::Relaxed) {
                    if let Ok((_, _)) = listener.accept() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let mut updater = stutter_watch::updater::UpdateController::default();
            updater.maybe_auto_check(&config.updates);
            Ok(Box::new(App {
                path: file,
                config,
                page: 0,
                data,
                error,
                alive,
                endpoint,
                selected: None,
                incident: Vec::new(),
                entries: Vec::new(),
                last_scan: Instant::now() - Duration::from_secs(10),
                shown: [true; 9],
                pending: None,
                selected_header: None,
                selected_insight: None,
                importing: None,
                saving_png: None,
                pending_png_path: None,
                copied_until: None,
                saved_png_until: None,
                incident_card_rect: None,
                card_preview_open: false,
                mango_view: false,
                selected_modified: None,
                analysis_open: false,
                confirm_delete: false,
                updater,
                work: stutter_watch::workbench::Workbench::default(),
                hud_live: stutter_watch::dashboard::HudLiveBuffer::default(),
                hud_last_ts: None,
                node_selected_metric: None,
                node_editor_open: false,
                diag_feedback: None,
            }))
        }),
    )
    .map_err(|e| anyhow::anyhow!(e.to_string()))
}

struct Capture {
    points: Vec<Point>,
    mango: bool,
    header: Option<Incident>,
    insight: Option<stutter_watch::incident_analysis::IncidentInsight>,
}
type LoadedIncident = std::sync::mpsc::Receiver<Result<Capture>>;
struct App {
    path: PathBuf,
    config: Config,
    page: usize,
    data: Arc<Mutex<Option<Snapshot>>>,
    error: Arc<Mutex<String>>,
    alive: Arc<AtomicBool>,
    endpoint: PathBuf,
    selected: Option<PathBuf>,
    incident: Vec<Point>,
    entries: Vec<(PathBuf, String)>,
    last_scan: Instant,
    shown: [bool; 9],
    pending: Option<LoadedIncident>,
    selected_header: Option<Incident>,
    selected_insight: Option<stutter_watch::incident_analysis::IncidentInsight>,
    importing: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>>>>,
    saving_png: Option<std::sync::mpsc::Receiver<Result<Option<PathBuf>>>>,
    pending_png_path: Option<PathBuf>,
    copied_until: Option<Instant>,
    saved_png_until: Option<Instant>,
    incident_card_rect: Option<egui::Rect>,
    card_preview_open: bool,
    mango_view: bool,
    selected_modified: Option<std::time::SystemTime>,
    analysis_open: bool,
    confirm_delete: bool,
    updater: stutter_watch::updater::UpdateController,
    work: stutter_watch::workbench::Workbench,
    hud_live: stutter_watch::dashboard::HudLiveBuffer,
    hud_last_ts: Option<u64>,
    node_selected_metric: Option<stutter_watch::config::HudMetric>,
    node_editor_open: bool,
    diag_feedback: Option<String>,
}
impl Drop for App {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
        let _ = std::fs::remove_file(&self.endpoint);
    }
}
