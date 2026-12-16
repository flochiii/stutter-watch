use super::layout::layout;
use super::*;
use chrono::{DateTime, Local};
use serde_json::Value;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog,
};

pub(super) fn build_report_rows(s: &Window) -> Vec<ReportRow> {
    let mut rows = Vec::new();
    if s.work.result.get("before").is_some()
        && let Some(base_id) = s.work.baseline.as_deref()
        && let Some(cmp_id) = s.work.selected.as_deref()
    {
        let find_name = |target_id: &str| {
            s.work
                .captures
                .iter()
                .find(|c| c["id"].as_str() == Some(target_id))
                .map(|c| format_capture_label(c, false, false, &s.text))
                .unwrap_or_else(|| target_id[..target_id.len().min(8)].to_owned())
        };
        rows.push(ReportRow::CompareLine(
            format!("● {}", find_name(base_id)),
            true,
        ));
        rows.push(ReportRow::CompareLine(
            format!("◆ {}", find_name(cmp_id)),
            false,
        ));
        rows.push(ReportRow::Text(String::new()));
    }
    rows.extend(parse_report_rows(&s.work.report));
    rows
}
unsafe fn read_fields(hwnd: HWND, s: &mut Window) {
    unsafe {
        let get = |id| {
            GetDlgItem(Some(hwnd), id)
                .map(window_text)
                .unwrap_or_default()
        };
        s.work.query = get(100);
        s.work.name = get(111);
        s.work.target = get(113);
        s.work.notes = get(115);
        s.work.scene = get(117);
        s.work.start = get(119);
        s.work.end = get(121);
        s.work.target_fps = get(123);
        s.work.profile = get(125);
        s.work.hardware = get(161);
        s.work.os = get(163);
    }
}
fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes + 512) / 1024)
    } else {
        format!("{bytes} B")
    }
}
fn describe_summary(summary: &str, text: &Text) -> String {
    let lang = text.get("analysis_run");
    let uk = lang == "Аналізувати";
    let ru = lang == "Анализировать";
    if summary == "manual" {
        if uk {
            "Ручна мітка".into()
        } else if ru {
            "Ручная метка".into()
        } else {
            "Manual bookmark".into()
        }
    } else if summary == "imported" {
        if uk {
            "Імпорт".into()
        } else if ru {
            "Импорт".into()
        } else {
            "Imported".into()
        }
    } else if let Some(rest) = summary.strip_prefix("incident:")
        && let Ok(flags) = rest.parse::<u16>()
    {
        let mut parts = Vec::new();
        if flags & (crate::assessment::CPU_BUSY | crate::assessment::CPU_STALL) != 0 {
            parts.push("CPU");
        }
        if flags
            & (crate::assessment::RAM_BUSY
                | crate::assessment::RAM_LOW
                | crate::assessment::MEMORY_STALL)
            != 0
        {
            parts.push("RAM");
        }
        if flags & (crate::assessment::DISK | crate::assessment::IO_STALL) != 0 {
            parts.push(if uk || ru { "Диск" } else { "Disk" });
        }
        if flags & (crate::assessment::DPC | crate::assessment::DRIVER) != 0 {
            parts.push("DPC");
        }
        if flags
            & (crate::assessment::PRESENT | crate::assessment::FRAME_JANK | crate::assessment::DWM)
            != 0
        {
            parts.push(if uk {
                "Кадри"
            } else if ru {
                "Кадры"
            } else {
                "Frames"
            });
        }
        if parts.is_empty() {
            if uk {
                "Інцидент".into()
            } else if ru {
                "Инцидент".into()
            } else {
                "Incident".into()
            }
        } else {
            let kind = parts.join("/");
            if uk {
                format!("Інцидент: {kind}")
            } else if ru {
                format!("Инцидент: {kind}")
            } else {
                format!("Incident: {kind}")
            }
        }
    } else if summary == "frames" {
        if uk {
            "Кадри + Телеметрія".into()
        } else if ru {
            "Кадры + Телеметрия".into()
        } else {
            "Frames + Telemetry".into()
        }
    } else if uk {
        "Телеметрія".into()
    } else if ru {
        "Телеметрия".into()
    } else {
        "Telemetry".into()
    }
}
fn format_capture_label(
    capture: &Value,
    is_baseline: bool,
    is_compared: bool,
    text: &Text,
) -> String {
    let lang = text.get("analysis_run");
    let uk = lang == "Аналізувати";
    let ru = lang == "Анализировать";
    let prefix = if is_baseline {
        if uk || ru {
            "● [БАЗА] "
        } else {
            "● [BASE] "
        }
    } else if is_compared {
        if uk {
            "◆ [ПОРІВН.] "
        } else if ru {
            "◆ [СРАВН.] "
        } else {
            "◆ [CMP] "
        }
    } else {
        ""
    };
    let when = capture["modified_ms"]
        .as_u64()
        .and_then(|ms| DateTime::from_timestamp_millis(ms as i64))
        .map(|dt| {
            dt.with_timezone(&Local)
                .format("%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default();
    let custom = capture["metadata"]["name"]
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned);
    let kind = describe_summary(capture["summary"].as_str().unwrap_or("continuous"), text);
    let size = format_bytes(capture["bytes"].as_u64().unwrap_or(0));
    let segs = capture["segments"].as_u64().unwrap_or(1);
    let size_label = if segs > 1 {
        format!("{size} ({segs})")
    } else {
        size
    };
    let label = match custom {
        Some(name) => format!("{name} · {size_label}"),
        None => format!("{kind} · {size_label}"),
    };
    if when.is_empty() {
        format!("{prefix}{label}")
    } else {
        format!("{prefix}{when} · {label}")
    }
}
fn parse_report_rows(markdown: &str) -> Vec<ReportRow> {
    let mut rows = Vec::new();
    let mut in_table = false;
    for raw in markdown.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            in_table = false;
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let cells: Vec<String> = trimmed
                .trim_matches('|')
                .split('|')
                .map(|c| c.trim().to_owned())
                .collect();
            if cells
                .iter()
                .all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':'))
            {
                continue;
            }
            let header = !in_table;
            in_table = true;
            rows.push(ReportRow::Table(cells, header));
        } else if let Some(h) = trimmed.strip_prefix("# ") {
            in_table = false;
            rows.push(ReportRow::Heading(h.to_owned()));
        } else {
            in_table = false;
            rows.push(ReportRow::Text(trimmed.to_owned()));
        }
    }
    rows
}
pub(super) unsafe fn update(hwnd: HWND, s: &mut Window) {
    unsafe {
        let compared_id = s
            .work
            .result
            .get("before")
            .is_some()
            .then_some(s.work.selected.as_deref())
            .flatten();
        let next_list: Vec<String> = s
            .work
            .captures
            .iter()
            .map(|capture| {
                let id = capture["id"].as_str();
                format_capture_label(
                    capture,
                    s.work.baseline.as_deref() == id && id.is_some(),
                    compared_id == id && id.is_some() && s.work.baseline.as_deref() != id,
                    &s.text,
                )
            })
            .collect();
        if next_list != s.list_signature {
            s.list_signature = next_list;
            send(s.list, LB_RESETCONTENT, WPARAM(0), LPARAM(0));
            for (index, label) in s.list_signature.iter().enumerate() {
                send(
                    s.list,
                    LB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(wide(label).as_ptr() as isize),
                );
                if s.work.selected.as_deref()
                    == s.work.captures.get(index).and_then(|c| c["id"].as_str())
                {
                    send(s.list, LB_SETCURSEL, WPARAM(index), LPARAM(0));
                }
            }
        } else if let Some(selected_id) = s.work.selected.as_deref()
            && let Some(index) = s
                .work
                .captures
                .iter()
                .position(|c| c["id"].as_str() == Some(selected_id))
        {
            let current = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            if current != index as isize {
                send(s.list, LB_SETCURSEL, WPARAM(index), LPARAM(0));
            }
        }

        for (id, value) in [
            (111, &s.work.name),
            (113, &s.work.target),
            (115, &s.work.notes),
            (117, &s.work.scene),
            (119, &s.work.start),
            (121, &s.work.end),
            (123, &s.work.target_fps),
            (125, &s.work.profile),
            (161, &s.work.hardware),
            (163, &s.work.os),
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                set_text(control, value);
            }
        }

        if let Ok(combo) = GetDlgItem(Some(hwnd), 126) {
            let mut next_regions = vec![s.text.get("analysis_whole_capture").to_owned()];
            let range = s
                .work
                .start
                .parse::<f64>()
                .ok()
                .zip(s.work.end.parse::<f64>().ok());
            let mut selected = 0;
            for (index, region) in s.work.regions.iter().enumerate() {
                next_regions.push(region["name"].as_str().unwrap_or_default().to_owned());
                if range.is_some_and(|(start, end)| {
                    region["start_ms"].as_f64() == Some(start)
                        && region["end_ms"].as_f64() == Some(end)
                }) {
                    selected = index + 1;
                }
            }
            if selected == 0 && (!s.work.start.trim().is_empty() || !s.work.end.trim().is_empty()) {
                selected = s.work.regions.len() + 1;
                next_regions.push(s.text.get("analysis_custom_range").to_owned());
            }
            if next_regions != s.region_signature {
                s.region_signature = next_regions;
                send(combo, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
                for label in &s.region_signature {
                    send(
                        combo,
                        CB_ADDSTRING,
                        WPARAM(0),
                        LPARAM(wide(label).as_ptr() as isize),
                    );
                }
            }
            let current = send(combo, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            if current != selected as isize {
                send(combo, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
            }
        }

        if s.work.report.is_empty() {
            s.report_scroll = 0;
        }
        let load_more = GetDlgItem(Some(hwnd), 145);
        if let Ok(control) = load_more {
            let caption = if let Some(offset) = s.work.next_offset {
                let loaded = s.work.captures.len().min(offset);
                format!(
                    "{} ({loaded}/{})",
                    s.text.get("analysis_load_more"),
                    s.work.total_captures
                )
            } else if s.work.indexing_count > 0 {
                s.text
                    .get("analysis_indexing")
                    .replace("{count}", &s.work.indexing_count.to_string())
            } else {
                String::new()
            };
            let _ = ShowWindow(control, if caption.is_empty() { SW_HIDE } else { SW_SHOW });
            set_text(control, &caption);
            let _ = EnableWindow(control, !s.work.busy() && s.work.next_offset.is_some());
        }
        set_text(
            s.status,
            if !s.work.error.is_empty() {
                &s.work.error
            } else if s.work.busy() {
                s.text.get("analysis_busy")
            } else {
                s.text.get("analysis_hint")
            },
        );
        for id in [
            100, 101, 102, 111, 113, 115, 117, 119, 121, 123, 125, 126, 130, 131, 132, 133, 134,
            135, 136, 137, 138, 139, 140, 142, 143, 144, 145, 161, 163,
        ] {
            if let Ok(control) = GetDlgItem(Some(hwnd), id) {
                let has_selection = s.work.selected.is_some();
                let ready = !s.work.busy()
                    && match id {
                        130..=132 | 144 => has_selection,
                        133 => has_selection && s.work.baseline.is_some(),
                        136..=138 => has_selection && !s.work.report.is_empty(),
                        _ => true,
                    };
                let _ = EnableWindow(control, ready);
            }
        }
        invalidate_painted_regions(hwnd, s);
    }
}
unsafe fn choose_export_path(
    owner: HWND,
    default_name: &str,
    filter_name: &str,
    filter_spec: &str,
    ext: &str,
) -> Option<PathBuf> {
    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<Option<PathBuf>> {
            let dialog: IFileSaveDialog =
                CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR)?;
            let name_w = wide(filter_name);
            let spec_w = wide(filter_spec);
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: PCWSTR(name_w.as_ptr()),
                pszSpec: PCWSTR(spec_w.as_ptr()),
            }])?;
            let ext_w = wide(ext);
            dialog.SetDefaultExtension(PCWSTR(ext_w.as_ptr()))?;
            let file_w = wide(default_name);
            dialog.SetFileName(PCWSTR(file_w.as_ptr()))?;
            if let Err(error) = dialog.Show(Some(owner)) {
                if error.code().0 as u32 == 0x800704c7 {
                    return Ok(None);
                }
                return Err(error.into());
            }
            let item = dialog.GetResult()?;
            let raw = item.GetDisplayName(windows::Win32::UI::Shell::SIGDN_FILESYSPATH)?;
            let path = PathBuf::from(raw.to_string()?);
            CoTaskMemFree(Some(raw.0.cast()));
            Ok(Some(path))
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result.ok().flatten()
    }
}
unsafe fn export_with_dialog(hwnd: HWND, s: &mut Window, format: &str) {
    unsafe {
        let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S");
        let kind = if s.work.result.get("before").is_some() {
            "comparison"
        } else {
            "analysis"
        };
        let default_name = format!("{kind}-{stamp}.{format}");
        let (filter_name, filter_spec) = match format {
            "png" => ("PNG Image", "*.png"),
            "md" => ("Markdown Document", "*.md"),
            _ => ("JSON Report", "*.json"),
        };
        let Some(path) = choose_export_path(hwnd, &default_name, filter_name, filter_spec, format)
        else {
            return;
        };
        let export_root = s
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .config
            .logs_dir
            .clone();
        if let Err(error) = stutter_watch::workflow::preserve_destination(&export_root, &path) {
            s.work.error = error.to_string();
            return;
        }
        let bytes = match format {
            "png" => {
                match stutter_watch::analysis_card::render_for_language(
                    &s.work.report,
                    &s.work.result,
                    &s.work.language,
                ) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        s.work.error = error.to_string();
                        return;
                    }
                }
            }
            "md" => s.work.report.as_bytes().to_vec(),
            _ => match serde_json::to_vec_pretty(&s.work.result) {
                Ok(bytes) => bytes,
                Err(error) => {
                    s.work.error = error.to_string();
                    return;
                }
            },
        };
        match std::fs::write(&path, bytes) {
            Ok(()) => s.work.error = format!("Saved: {}", path.display()),
            Err(error) => s.work.error = error.to_string(),
        }
    }
}
pub(super) unsafe fn handle_command(hwnd: HWND, s: &mut Window, wp: WPARAM) -> Option<LRESULT> {
    unsafe {
        let id = wp.0 & 0xffff;
        let code = (wp.0 >> 16) & 0xffff;
        if !(id == 102 && code == LBN_SELCHANGE as usize
            || id == 126 && code == CBN_SELCHANGE as usize
            || (id == 101 || (130..=144).contains(&id)) && code == BN_CLICKED as usize)
        {
            return None;
        }
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        if s.work.busy() {
            return Some(LRESULT(0));
        }
        read_fields(hwnd, s);
        if s.work.selected.is_none() {
            let idx = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            if idx >= 0
                && let Some(selected_id) = s
                    .work
                    .captures
                    .get(idx as usize)
                    .and_then(|c| c["id"].as_str())
            {
                s.work.selected = Some(selected_id.to_owned());
            }
        }
        match id {
            143 => {
                s.details_open = !s.details_open;
                s.report_scroll = 0;
                layout(hwnd, s);
            }
            144 => {
                if s.work.selected.is_some()
                    && MessageBoxW(
                        Some(hwnd),
                        PCWSTR(wide(s.text.get("delete_confirm_body")).as_ptr()),
                        PCWSTR(wide(s.text.get("delete_confirm_title")).as_ptr()),
                        MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                    ) == IDYES
                {
                    s.work.action(config.logs_dir, "delete");
                }
            }
            126 => {
                let index = GetDlgItem(Some(hwnd), 126)
                    .map(|c| send(c, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0)
                    .unwrap_or(0);
                if index == 0 {
                    s.work.start.clear();
                    s.work.end.clear();
                    s.work.scene.clear();
                } else if index > 0
                    && let Some(region) = s.work.regions.get(index as usize - 1)
                {
                    s.work.start = region["start_ms"]
                        .as_f64()
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    s.work.end = region["end_ms"]
                        .as_f64()
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    s.work.scene = region["name"].as_str().unwrap_or_default().into();
                }
            }
            102 if code == LBN_SELCHANGE as usize => {
                let i = send(s.list, LB_GETCURSEL, WPARAM(0), LPARAM(0)).0 as usize;
                if let Some(id) = s
                    .work
                    .captures
                    .get(i)
                    .and_then(|c| c["id"].as_str())
                    .map(str::to_owned)
                {
                    s.work.select(config.logs_dir.clone(), id);
                }
            }
            101 => s.work.action(config.logs_dir, "list"),
            145 => s.work.action(config.logs_dir, "list_more"),
            130 => s.work.action(config.logs_dir, "analyze"),
            131 => s.work.action(config.logs_dir, "save_metadata"),
            132 => s.work.baseline = s.work.selected.clone(),
            133 => s.work.action(config.logs_dir, "compare"),
            134 => s.work.action(config.logs_dir, "load_profile"),
            135 => s.work.action(config.logs_dir, "save_profile"),
            139 => {
                let mut updated = config.clone();
                let checked = |id| {
                    GetDlgItem(Some(hwnd), id)
                        .is_ok_and(|c| send(c, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1)
                };
                updated.diagnostics.hard_faults = checked(140);
                updated.diagnostics.sensors = checked(142);
                updated.collection.set_flags(
                    stutter_watch::workbench::SOURCE_KEYS
                        .map(|key| s.work.sources.iter().any(|v| v == key)),
                );
                match s
                    .sender
                    .try_send(Command::Apply(Box::new(config), Box::new(updated)))
                {
                    Ok(()) => s.work.error.clear(),
                    Err(error) => s.work.error = error.to_string(),
                };
            }
            136..=138 if !s.work.report.is_empty() => {
                export_with_dialog(
                    hwnd,
                    s,
                    match id {
                        136 => "json",
                        137 => "md",
                        _ => "png",
                    },
                );
            }
            _ => {}
        }
        update(hwnd, s);
        Some(LRESULT(0))
    }
}
