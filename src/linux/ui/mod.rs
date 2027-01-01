use super::*;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Stroke, Vec2};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use stutter_watch::design;
use stutter_watch::i18n::{LANGUAGE_NAMES, LANGUAGES, Text};
mod configuration;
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
    run_with_visibility(path, true)
}

pub fn run_hidden(path: &Path) -> Result<()> {
    run_with_visibility(path, false)
}

fn run_with_visibility(path: &Path, show_panel: bool) -> Result<()> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(runtime(path)?.with_extension("gui.lock"))?;
    if lock.try_lock().is_err() {
        return if show_panel { open_panel(path) } else { Ok(()) };
    }
    let endpoint = socket(path, true)?;
    if endpoint.exists() {
        std::fs::remove_file(&endpoint)?;
    }
    let listener = std::os::unix::net::UnixListener::bind(&endpoint)?;
    listener.set_nonblocking(true)?;
    let config = Config::read_existing(path)?;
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
            .with_visible(show_panel)
            .with_inner_size([design::DEFAULT_WIDTH as f32, design::DEFAULT_HEIGHT as f32])
            .with_min_inner_size([design::MIN_WIDTH as f32, design::MIN_HEIGHT as f32])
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
            cc.egui_ctx.set_zoom_factor(design::ui_scale(
                96,
                design::DEFAULT_WIDTH,
                design::DEFAULT_HEIGHT,
            ) as f32);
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
            let config_client =
                configuration::ConfigClient::new(file.clone(), &config, alive.clone());
            let panel_visible = Arc::new(AtomicBool::new(show_panel));
            let received = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(10)));
            let state = data.clone();
            let errors = error.clone();
            let running = alive.clone();
            let config_path = file.clone();
            let ctx = cc.egui_ctx.clone();
            let last_received = received.clone();
            let visibility = panel_visible.clone();
            std::thread::spawn(move || {
                let mut generation = 0;
                let mut cursor = 0;
                let history_points = Arc::new(Mutex::new(Vec::new()));
                let mut failures = 0;
                while running.load(Ordering::Relaxed) {
                    let mut more = false;
                    match rpc(&config_path, &format!("snapshot2 {generation} {cursor}")) {
                        Ok(value) => match serde_json::from_value::<Snapshot>(value) {
                            Ok(mut snapshot) => {
                                failures = 0;
                                *last_received.lock().unwrap_or_else(|p| p.into_inner()) =
                                    Instant::now();
                                let mut history =
                                    history_points.lock().unwrap_or_else(|p| p.into_inner());
                                if snapshot.history_reset {
                                    history.clear();
                                }
                                generation = snapshot.history_generation;
                                cursor = snapshot.history_cursor;
                                more = snapshot.history_more;
                                for point in snapshot.points.drain(..) {
                                    history.push(point);
                                }
                                let cutoff = now_ms().saturating_sub(600_000);
                                history.retain(|point| point.ts >= cutoff);
                                if history.len() > 6002 {
                                    let extra = history.len() - 6002;
                                    history.drain(..extra);
                                }
                                drop(history);
                                *state.lock().unwrap_or_else(|p| p.into_inner()) =
                                    Some(Arc::new(UiSnapshot {
                                        snapshot,
                                        history_points: Arc::clone(&history_points),
                                    }));
                                let mut error = errors.lock().unwrap_or_else(|p| p.into_inner());
                                if error.starts_with("Recorder connection:") {
                                    error.clear();
                                }
                            }
                            Err(e) => {
                                *errors.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string()
                            }
                        },
                        Err(e) => {
                            *errors.lock().unwrap_or_else(|p| p.into_inner()) =
                                format!("Recorder connection: {e}")
                        }
                    };
                    if last_received
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .elapsed()
                        >= Duration::from_secs(3)
                    {
                        failures += 1;
                        if failures >= 10 && !visibility.load(Ordering::Relaxed) {
                            running.store(false, Ordering::Relaxed);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    }
                    ctx.request_repaint();
                    std::thread::sleep(Duration::from_millis(if more { 20 } else { 500 }));
                }
            });
            let running = alive.clone();
            let ctx = cc.egui_ctx.clone();
            let visibility = panel_visible.clone();
            std::thread::spawn(move || {
                while running.load(Ordering::Relaxed) {
                    if let Ok((stream, _)) = listener.accept() {
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
                        let mut request = String::new();
                        if stream.take(32).read_to_string(&mut request).is_ok() && request != "ping"
                        {
                            visibility.store(true, Ordering::Relaxed);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let mut updater = stutter_watch::updater::UpdateController::default();
            updater.maybe_auto_check(&config.updates);
            Ok(Box::new(App {
                path: file,
                config_client,
                config,
                page: 0,
                data,
                error,
                alive,
                panel_visible,
                received,
                exit_requested: false,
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
struct UiSnapshot {
    snapshot: Snapshot,
    history_points: Arc<Mutex<Vec<Point>>>,
}
impl std::ops::Deref for UiSnapshot {
    type Target = Snapshot;
    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}
type LoadedIncident = std::sync::mpsc::Receiver<Result<Capture>>;
struct App {
    path: PathBuf,
    config: Config,
    config_client: configuration::ConfigClient,
    page: usize,
    data: Arc<Mutex<Option<Arc<UiSnapshot>>>>,
    error: Arc<Mutex<String>>,
    alive: Arc<AtomicBool>,
    panel_visible: Arc<AtomicBool>,
    received: Arc<Mutex<Instant>>,
    exit_requested: bool,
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
