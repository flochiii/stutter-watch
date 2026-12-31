use super::*;

pub(super) unsafe fn send(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { SendMessageW(hwnd, msg, Some(wp), Some(lp)) }
}

pub(super) unsafe fn control(
    hwnd: HWND,
    s: &mut State,
    class: PCWSTR,
    label: &str,
    id: usize,
    style: WINDOW_STYLE,
    page: usize,
) -> HWND {
    unsafe {
        let text = wide(label);
        let c = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(text.as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            0,
            0,
            Some(hwnd),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .unwrap_or_default();
        let _ = send(c, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(1));
        if class.to_string().is_ok_and(|name| name == "BUTTON") {
            s.theme.attach(
                c,
                if style.0 & 15 == BS_AUTOCHECKBOX as u32 {
                    Kind::Checkbox
                } else {
                    Kind::Button
                },
                s.font,
            );
        } else if class.to_string().is_ok_and(|name| name == "COMBOBOX") {
            s.theme.attach(c, Kind::Combo, s.font);
        }
        s.controls.push((c, page));
        c
    }
}
pub(super) unsafe fn setup(hwnd: HWND, s: &mut State) {
    unsafe {
        let language = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .language
            .clone();
        let labels = Text::new(&language);
        for (i, key) in ["live", "data", "incidents", "settings"].iter().enumerate() {
            control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                10 + i,
                WS_TABSTOP,
                usize::MAX,
            );
        }
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mark"),
            20,
            WS_TABSTOP,
            usize::MAX,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("pause"),
            21,
            WS_TABSTOP,
            usize::MAX,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("quit"),
            22,
            WS_TABSTOP,
            usize::MAX,
        );
        s.footer = control(hwnd, s, w!("STATIC"), "", 31, WINDOW_STYLE(0), usize::MAX);
        s.tooltip = CreateWindowExW(
            WS_EX_TOPMOST,
            TOOLTIPS_CLASSW,
            None,
            WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            Some(hwnd),
            None,
            None,
            None,
        )
        .unwrap_or_default();
        send(
            s.tooltip,
            TTM_SETMAXTIPWIDTH,
            WPARAM(0),
            LPARAM(360 * s.dpi as isize / 96),
        );
        send(
            s.tooltip,
            TTM_SETDELAYTIME,
            WPARAM(TTDT_INITIAL as usize),
            LPARAM(350),
        );
        for (i, label) in [
            "CPU",
            labels.get("memory"),
            labels.get("linux_read"),
            "Present API",
            "UI",
            "DPC",
            "ISR",
            labels.get("linux_write"),
            "GPU",
            "VRAM",
        ]
        .iter()
        .enumerate()
        {
            let c = control(
                hwnd,
                s,
                w!("BUTTON"),
                label,
                400 + i,
                WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                4,
            );
            send(c, BM_SETCHECK, WPARAM(1), LPARAM(0));
        }
        let config = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .clone();
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("collect_hint"),
            40,
            WINDOW_STYLE(0),
            1,
        );
        for (i, key) in SOURCE_KEYS.iter().enumerate() {
            let c = control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                100 + i,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                1,
            );
            let _ = send(
                c,
                BM_SETCHECK,
                WPARAM(usize::from(config.collection.flags()[i])),
                LPARAM(0),
            );
            s.checks.push(c);
            let help = control(
                hwnd,
                s,
                w!("STATIC"),
                "ⓘ",
                500 + i,
                WINDOW_STYLE(windows::Win32::System::SystemServices::SS_NOTIFY.0),
                1,
            );
            s.help_texts.push(wide(labels.get(&format!("help_{key}"))));
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd,
                uId: help.0 as usize,
                lpszText: PWSTR(s.help_texts[i].as_mut_ptr()),
                ..Default::default()
            };
            send(
                s.tooltip,
                TTM_ADDTOOLW,
                WPARAM(0),
                LPARAM((&info as *const TTTOOLINFOW) as isize),
            );
        }
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("history_mode"),
            46,
            WINDOW_STYLE(0),
            1,
        );
        s.mode = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            200,
            WINDOW_STYLE((CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS) as u32)
                | WS_TABSTOP,
            1,
        );
        for key in ["lossless", "summary"] {
            let text = wide(s.text.get(key));
            send(
                s.mode,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
            );
        }
        send(
            s.mode,
            CB_SETCURSEL,
            WPARAM(usize::from(config.history.mode == HistoryMode::Summary)),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("budget"),
            42,
            WINDOW_STYLE(0),
            1,
        );
        s.budget = control(
            hwnd,
            s,
            w!("EDIT"),
            &budget_text(config.history.ordinary_budget_bytes),
            201,
            WS_BORDER | WS_TABSTOP,
            1,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("retention"),
            43,
            WINDOW_STYLE(0),
            1,
        );
        s.retention = control(
            hwnd,
            s,
            w!("EDIT"),
            &config.history.retention_hours.to_string(),
            202,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            1,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("language"),
            47,
            WINDOW_STYLE(0),
            3,
        );
        s.language = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            203,
            WINDOW_STYLE(
                (CBS_DROPDOWNLIST | CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | CBS_NOINTEGRALHEIGHT)
                    as u32,
            ) | WS_TABSTOP
                | WS_VSCROLL,
            3,
        );
        for name in LANGUAGE_NAMES {
            let text = wide(name);
            send(
                s.language,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(text.as_ptr() as isize),
            );
        }
        send(
            s.language,
            CB_SETCURSEL,
            WPARAM(
                LANGUAGES
                    .iter()
                    .position(|&l| l == config.language)
                    .unwrap_or(0),
            ),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("apply"),
            204,
            WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
            1,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("details"),
            205,
            WS_TABSTOP,
            1,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("incident_hint"),
            45,
            WINDOW_STYLE(0),
            2,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("import_mangohud"),
            301,
            WS_TABSTOP,
            2,
        );
        let copy_btn = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("copy_summary"),
            302,
            WS_TABSTOP,
            2,
        );
        let _ = EnableWindow(copy_btn, false);
        let png_btn = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("save_png"),
            303,
            WS_TABSTOP,
            2,
        );
        let _ = EnableWindow(png_btn, false);
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("copied"),
            304,
            WINDOW_STYLE(0),
            2,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("analysis_workspace"),
            305,
            WS_TABSTOP,
            2,
        );
        s.list = control(
            hwnd,
            s,
            w!("LISTBOX"),
            "",
            300,
            WS_BORDER
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE((LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32),
            2,
        );
        send(
            s.mode,
            CB_SETITEMHEIGHT,
            WPARAM(usize::MAX),
            LPARAM((26 * s.dpi / 96) as isize),
        );
        send(
            s.language,
            CB_SETITEMHEIGHT,
            WPARAM(usize::MAX),
            LPARAM((26 * s.dpi / 96) as isize),
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("tray_choose"),
            610,
            WINDOW_STYLE(0),
            3,
        );
        for (i, key) in TRAY_KEYS.iter().enumerate() {
            let c = control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                600 + i,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                3,
            );
            send(
                c,
                BM_SETCHECK,
                WPARAM(usize::from(config.tray_display.flags()[i])),
                LPARAM(0),
            );
            s.tray_checks.push(c);
        }
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("apply"),
            612,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("tray_preview"),
            613,
            WINDOW_STYLE(0),
            3,
        );
        s.tray_preview = control(hwnd, s, w!("STATIC"), "", 614, WINDOW_STYLE(0), 3);
        s.theme.attach(s.tray_preview, Kind::Preview, s.font);
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("settings_general"),
            620,
            WINDOW_STYLE(0),
            3,
        );
        let autostart_on = s.shared.lock().unwrap_or_else(|p| p.into_inner()).autostart;
        s.autostart_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("autostart"),
            621,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.autostart_check,
            BM_SETCHECK,
            WPARAM(usize::from(autostart_on)),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("logs"),
            622,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("report"),
            623,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("export_log_report"),
            657,
            WS_TABSTOP,
            3,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("settings_updates"),
            624,
            WINDOW_STYLE(0),
            3,
        );
        s.auto_update_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_auto_check"),
            625,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.auto_update_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.updates.auto_check)),
            LPARAM(0),
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("monitor_charts_heading"),
            680,
            WINDOW_STYLE(0),
            3,
        );
        for slot in 0..4usize {
            let combo = control(
                hwnd,
                s,
                w!("COMBOBOX"),
                "",
                681 + slot,
                WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP | WS_VSCROLL,
                3,
            );
            for chart in crate::config::MonitorChart::ALL {
                let label = wide(labels.get(chart.label_key()));
                send(
                    combo,
                    CB_ADDSTRING,
                    WPARAM(0),
                    LPARAM(label.as_ptr() as isize),
                );
            }
            let selected = crate::config::MonitorChart::ALL
                .iter()
                .position(|c| *c == config.monitor_charts[slot])
                .unwrap_or(slot);
            send(combo, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
        }
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("mcp_heading"),
            670,
            WINDOW_STYLE(0),
            3,
        );
        s.mcp_enabled_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_enable"),
            671,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_enabled_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.enabled)),
            LPARAM(0),
        );
        s.mcp_additive_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_t1"),
            672,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_additive_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.scopes.additive)),
            LPARAM(0),
        );
        s.mcp_configure_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_t2"),
            673,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_configure_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.scopes.configure)),
            LPARAM(0),
        );
        s.mcp_destructive_check = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("mcp_t3"),
            674,
            WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
            3,
        );
        send(
            s.mcp_destructive_check,
            BM_SETCHECK,
            WPARAM(usize::from(config.mcp.scopes.destructive)),
            LPARAM(0),
        );
        for (id, tip) in [
            (679usize, labels.get("mcp_enable_tip")),
            (675usize, labels.get("mcp_t1_tip")),
            (676usize, labels.get("mcp_t2_tip")),
            (677usize, labels.get("mcp_t3_tip")),
        ] {
            let help = control(
                hwnd,
                s,
                w!("STATIC"),
                "ⓘ",
                id,
                WINDOW_STYLE(windows::Win32::System::SystemServices::SS_NOTIFY.0),
                3,
            );
            s.help_texts.push(wide(tip));
            let text_idx = s.help_texts.len() - 1;
            let info = TTTOOLINFOW {
                cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
                uFlags: TTF_IDISHWND | TTF_SUBCLASS,
                hwnd,
                uId: help.0 as usize,
                lpszText: PWSTR(s.help_texts[text_idx].as_mut_ptr()),
                ..Default::default()
            };
            send(
                s.tooltip,
                TTM_ADDTOOLW,
                WPARAM(0),
                LPARAM((&info as *const TTTOOLINFOW) as isize),
            );
        }
        control(
            hwnd,
            s,
            w!("STATIC"),
            &labels.format(
                "defender_tip",
                &[("path", config.logs_dir.display().to_string())],
            ),
            678,
            WINDOW_STYLE(0),
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_check_now"),
            626,
            WS_TABSTOP,
            3,
        );
        s.update_status_label = control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("v{}", env!("CARGO_PKG_VERSION")),
            627,
            WINDOW_STYLE(0),
            3,
        );
        control(
            hwnd,
            s,
            w!("STATIC"),
            labels.get("settings_hud"),
            630,
            WINDOW_STYLE(0),
            3,
        );
        for (cid, key, checked) in [
            (631, "hud_enabled", config.hud.enabled),
            (632, "hud_auto_game", config.hud.auto_show_in_game),
            (653, "hud_text_outline", config.hud.text_outline),
            (
                634,
                "hud_compact",
                config.hud.layout == crate::config::HudLayout::CompactBar,
            ),
            (640, "hud_show_fps", config.hud.show_fps),
            (641, "hud_show_1pct", config.hud.show_low_1pct),
            (642, "hud_show_framems", config.hud.show_frame_ms),
            (643, "cpu_total", config.hud.show_cpu),
            (644, "gpu", config.hud.show_gpu),
            (645, "memory", config.hud.show_ram),
            (646, "dpc", config.hud.show_dpc_delay),
            (660, "metric_gpu_temp", config.hud.show_gpu_temp),
            (661, "metric_gpu_clock", config.hud.show_gpu_clock),
            (662, "metric_gpu_power", config.hud.show_gpu_power),
            (663, "linux_vram", config.hud.show_vram),
        ] {
            let cb = control(
                hwnd,
                s,
                w!("BUTTON"),
                labels.get(key),
                cid,
                WINDOW_STYLE(BS_AUTOCHECKBOX as u32) | WS_TABSTOP,
                3,
            );
            send(cb, BM_SETCHECK, WPARAM(usize::from(checked)), LPARAM(0));
        }
        let corner_combo = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            635,
            WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            3,
        );
        for k in [
            "hud_corner_tl",
            "hud_corner_tr",
            "hud_corner_bl",
            "hud_corner_br",
        ] {
            let item = wide(labels.get(k));
            send(
                corner_combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(item.as_ptr() as isize),
            );
        }
        let corner_idx = match config.hud.corner {
            crate::config::HudCorner::TopLeft => 0,
            crate::config::HudCorner::TopRight => 1,
            crate::config::HudCorner::BottomLeft => 2,
            crate::config::HudCorner::BottomRight => 3,
        };
        send(corner_combo, CB_SETCURSEL, WPARAM(corner_idx), LPARAM(0));

        let rate_combo = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            636,
            WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            3,
        );
        for k in ["rate_auto_game", "rate_high", "rate_standard"] {
            let item = wide(labels.get(k));
            send(
                rate_combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(item.as_ptr() as isize),
            );
        }
        let rate_idx = match config.collection.rate_mode {
            crate::config::RateMode::AutoGame => 0,
            crate::config::RateMode::High => 1,
            crate::config::RateMode::Standard => 2,
        };
        send(rate_combo, CB_SETCURSEL, WPARAM(rate_idx), LPARAM(0));
        control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}: {}%", labels.get("hud_opacity"), config.hud.opacity_pct),
            639,
            WINDOW_STYLE(0),
            3,
        );
        let opacity_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            638,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        send(
            opacity_slider,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM((100 << 16) as isize),
        );
        send(
            opacity_slider,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(config.hud.opacity_pct as isize),
        );

        control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}:", labels.get("hud_graph_width")),
            649,
            WINDOW_STYLE(0),
            3,
        );
        let width_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            647,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        send(
            width_slider,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM(((600 << 16) | 120) as isize),
        );
        send(
            width_slider,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(config.hud.graph_width as isize),
        );
        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.graph_width.to_string(),
            648,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );

        control(
            hwnd,
            s,
            w!("STATIC"),
            &format!("{}: {}%", labels.get("hud_scale"), config.hud.scale_pct),
            651,
            WINDOW_STYLE(0),
            3,
        );
        let scale_slider = control(
            hwnd,
            s,
            TRACKBAR_CLASSW,
            "",
            650,
            WINDOW_STYLE(TBS_HORZ | TBS_NOTICKS) | WS_TABSTOP,
            3,
        );
        send(
            scale_slider,
            TBM_SETRANGE,
            WPARAM(1),
            LPARAM(((200 << 16) | 75) as isize),
        );
        send(
            scale_slider,
            TBM_SETPOS,
            WPARAM(1),
            LPARAM(config.hud.scale_pct as isize),
        );

        let accent_combo = control(
            hwnd,
            s,
            w!("COMBOBOX"),
            "",
            652,
            WINDOW_STYLE(CBS_DROPDOWNLIST as u32) | WS_TABSTOP,
            3,
        );
        for name in ["RTSS Orange", "Severity", "Cyan", "Green", "White"] {
            let item = wide(name);
            send(
                accent_combo,
                CB_ADDSTRING,
                WPARAM(0),
                LPARAM(item.as_ptr() as isize),
            );
        }
        let accent_idx = match config.hud.accent {
            crate::config::HudAccent::RtssOrange => 0,
            crate::config::HudAccent::Severity => 1,
            crate::config::HudAccent::Cyan => 2,
            crate::config::HudAccent::Green => 3,
            crate::config::HudAccent::White => 4,
        };
        send(accent_combo, CB_SETCURSEL, WPARAM(accent_idx), LPARAM(0));

        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.margin_x.to_string(),
            654,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );
        control(
            hwnd,
            s,
            w!("EDIT"),
            &config.hud.margin_y.to_string(),
            655,
            WS_BORDER | WS_TABSTOP | WINDOW_STYLE(ES_NUMBER as u32),
            3,
        );
        control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("hud_node_editor"),
            656,
            WS_TABSTOP,
            3,
        );
        s.banner_label = control(hwnd, s, w!("STATIC"), "", 700, WINDOW_STYLE(0), usize::MAX);
        s.banner_action = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_install"),
            701,
            WS_TABSTOP,
            usize::MAX,
        );
        s.banner_dismiss = control(
            hwnd,
            s,
            w!("BUTTON"),
            labels.get("updates_dismiss"),
            702,
            WS_TABSTOP,
            usize::MAX,
        );
        load_incidents(s);
    }
}
pub(super) fn banner_offset(s: &State) -> i32 {
    if s.updater.banner_visible() { 46 } else { 0 }
}
pub(super) fn plot_geometry(s: &State, width: i32, height: i32) -> (f32, f32, f32) {
    let top = (if s.page == 2 {
        352
    } else {
        crate::design::LIVE_TOP
    } + banner_offset(s)) as f32;
    let (w, h) = crate::design::chart_size(
        (width - 2 * crate::design::MARGIN) as f32,
        height as f32 - top,
        if s.page == 2 && s.mango_view { 1 } else { 2 },
    );
    (top, w.max(100.0), h.max(110.0))
}
pub(super) unsafe fn legend_geometry(
    s: &State,
    index: usize,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let (top, w, h) = plot_geometry(s, width, height);
    let (group, first, second) = if s.page == 2 {
        match index {
            0 | 1 => (0, 0, index == 1),
            2 | 7 => (1, 2, index == 7),
            3 | 4 => (2, 3, index == 4),
            5 | 6 => (3, 5, index == 6),
            _ => return (0, 0, 0, 0),
        }
    } else {
        let slots = s
            .shared
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .config
            .monitor_charts;
        let Some((slot_idx, chart)) = slots
            .iter()
            .enumerate()
            .find(|(_, c)| c.series().contains(&index))
        else {
            return (0, 0, 0, 0);
        };
        let series = chart.series();
        (slot_idx as i32, series[0], index != series[0])
    };
    let measure = |metric: usize| unsafe {
        let text = s
            .controls
            .iter()
            .find(|(c, _)| GetDlgCtrlID(*c) == 400 + metric as i32)
            .map(|(c, _)| window_text(*c))
            .unwrap_or_default();
        let text: Vec<_> = text.encode_utf16().collect();
        let dc = GetDC(None);
        let previous = SelectObject(dc, HGDIOBJ(s.font.0));
        let mut size = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &text, &mut size);
        SelectObject(dc, previous);
        ReleaseDC(None, dc);
        (size.cx * 96 / s.dpi.max(1)) + 26
    };
    let x = crate::design::MARGIN
        + (group % 2) * (w + crate::design::CHART_GAP) as i32
        + if second { measure(first) } else { 0 };
    let y = top as i32 + (group / 2) * (h + crate::design::CHART_GAP) as i32 + 24;
    (x, y, measure(index), 22)
}
pub(super) unsafe fn update_fonts(s: &mut State) {
    let language = s
        .shared
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .config
        .language
        .clone();
    let old = s.font;
    let small = s.small_font;
    s.font = s.fonts.font(crate::design::BODY_SIZE, s.dpi, &language);
    s.small_font = s.fonts.font(crate::design::SMALL_SIZE, s.dpi, &language);
    for (control, _) in &s.controls {
        unsafe {
            send(*control, WM_SETFONT, WPARAM(s.font.0 as usize), LPARAM(0));
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(old.0));
        let _ = DeleteObject(HGDIOBJ(small.0));
    }
}
pub(super) unsafe fn layout(hwnd: HWND, s: &mut State) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let k = s.dpi as f64 / 96.0;
        let width = (r.right as f64 / k) as i32;
        let height = (r.bottom as f64 / k) as i32;
        let mut nav_widths = [crate::design::NAV_WIDTH; 4];
        let mut action_widths = crate::design::ACTION_MIN_WIDTHS.map(|w| w as i32);
        let mut incident_action_widths = [180, 120, 120];
        let mut label_widths = [108, 64, 110, 74];
        if !s.controls.is_empty() {
            let dc = GetDC(Some(hwnd));
            let old = SelectObject(dc, HGDIOBJ(s.font.0));
            for (i, w) in nav_widths.iter_mut().enumerate() {
                if let Some((button, _)) = s
                    .controls
                    .iter()
                    .find(|(c, _)| GetDlgCtrlID(*c) == 10 + i as i32)
                {
                    let text: Vec<_> = window_text(*button).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    *w = crate::design::action_width(
                        size.cx as f32 / k as f32,
                        crate::design::NAV_WIDTH as f32,
                    ) as i32;
                }
            }
            for (i, w) in action_widths.iter_mut().enumerate() {
                if let Some((button, _)) = s
                    .controls
                    .iter()
                    .find(|(c, _)| GetDlgCtrlID(*c) == 20 + i as i32)
                {
                    let text: Vec<_> = window_text(*button).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    *w = crate::design::action_width(
                        size.cx as f32 / k as f32,
                        crate::design::ACTION_MIN_WIDTHS[i],
                    ) as i32;
                }
            }
            for (i, w) in incident_action_widths.iter_mut().enumerate() {
                if let Some((button, _)) = s
                    .controls
                    .iter()
                    .find(|(c, _)| GetDlgCtrlID(*c) == 301 + i as i32)
                {
                    let text: Vec<_> = window_text(*button).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    *w = crate::design::action_width(size.cx as f32 / k as f32, 112.0) as i32;
                }
            }
            for (i, id) in [46, 47, 42, 43].into_iter().enumerate() {
                if let Some((label, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == id) {
                    let text: Vec<_> = window_text(*label).encode_utf16().collect();
                    let mut size = SIZE::default();
                    let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                    label_widths[i] = (size.cx as f64 / k).ceil() as i32 + 2;
                }
            }
            SelectObject(dc, old);
            ReleaseDC(Some(hwnd), dc);
        }
        let mut nav_x = [crate::design::MARGIN; 4];
        for i in 1..4 {
            nav_x[i] = nav_x[i - 1] + nav_widths[i - 1] + crate::design::GAP;
        }
        let mut action_x = [0; 3];
        let mut right = width - crate::design::MARGIN;
        for i in (0..3).rev() {
            right -= action_widths[i];
            action_x[i] = right;
            right -= crate::design::GAP;
        }
        let mode_x = crate::design::MARGIN + label_widths[0] + crate::design::GAP;
        let settings_x = 468;
        let language_x = settings_x + label_widths[1] + crate::design::GAP;
        let budget_x = crate::design::MARGIN + label_widths[2] + crate::design::GAP;
        let retention_label_x = budget_x + 60 + 14;
        let retention_x = retention_label_x + label_widths[3] + crate::design::GAP;
        let b = banner_offset(s);
        let banner_visible = s.updater.banner_visible();
        let apply_w = {
            let mut w = 90;
            if let Some((btn, _)) = s.controls.iter().find(|(c, _)| GetDlgCtrlID(*c) == 204) {
                let dc = GetDC(Some(hwnd));
                let old = SelectObject(dc, HGDIOBJ(s.font.0));
                let text: Vec<_> = window_text(*btn).encode_utf16().collect();
                let mut size = SIZE::default();
                let _ = GetTextExtentPoint32W(dc, &text, &mut size);
                w = crate::design::action_width(size.cx as f32 / k as f32, 90.0) as i32;
                SelectObject(dc, old);
                ReleaseDC(Some(hwnd), dc);
            }
            w
        };
        for &(c, page) in &s.controls {
            let id = GetDlgCtrlID(c) as usize;
            if (10..=13).contains(&id) {
                theme::set_active(c, id - 10 == s.page);
            }
            let (x, y, w, h) = match id {
                10..=13 => (
                    nav_x[id - 10],
                    crate::design::MARGIN,
                    nav_widths[id - 10],
                    crate::design::NAV_HEIGHT,
                ),
                20..=22 => (
                    action_x[id - 20],
                    crate::design::MARGIN,
                    action_widths[id - 20],
                    crate::design::NAV_HEIGHT,
                ),
                31 => (18, height - 38, width - 36, 24),
                700 => (18, 74, (width - 296).max(160), 24),
                701 => (width - 266, 70, 126, 30),
                702 => (width - 132, 70, 114, 30),
                40 => (18, 76 + b, width - 36, 24),
                100..=113 => {
                    let i = id - 100;
                    (
                        18 + (i / 7) as i32 * 210,
                        104 + b + (i % 7) as i32 * 30,
                        if i < 7 { 170 } else { 195 },
                        26,
                    )
                }
                500..=513 => {
                    let i = id - 500;
                    (
                        if i < 7 { 196 } else { 431 },
                        104 + b + (i % 7) as i32 * 30,
                        24,
                        26,
                    )
                }
                46 => (18, 368 + b, label_widths[0], 22),
                47 => (settings_x, 108 + b, label_widths[1], 24),
                200 => (mode_x, 364 + b, 230, 100),
                42 => (18, 402 + b, label_widths[2], 22),
                201 => (budget_x, 398 + b, 60, 30),
                43 => (retention_label_x, 402 + b, label_widths[3], 22),
                202 => (retention_x, 398 + b, 60, 30),
                203 => (language_x, 104 + b, 170, 202),
                204 => (18, 444 + b, apply_w.max(115), 30),
                205 => (18, 486 + b, 180, 28),
                44 => (18, 500 + b, width - 36, (height - 586 - b).max(35)),
                45 => (18, 242 + b, width - 36, 102),
                301 => (18, 72 + b, incident_action_widths[0], 30),
                302 => (
                    18 + incident_action_widths[0] + crate::design::GAP,
                    72 + b,
                    incident_action_widths[1],
                    30,
                ),
                303 => (
                    18 + incident_action_widths[0]
                        + crate::design::GAP
                        + incident_action_widths[1]
                        + crate::design::GAP,
                    72 + b,
                    incident_action_widths[2],
                    30,
                ),
                304 => {
                    let left = 18
                        + incident_action_widths[0]
                        + crate::design::GAP
                        + incident_action_widths[1]
                        + crate::design::GAP
                        + incident_action_widths[2]
                        + 14;
                    (left, 76 + b, (width - 18 - left).max(80), 24)
                }
                305 => (width - 230, 72 + b, 212, 30),
                300 => (18, 112 + b, width - 36, 120),
                610 => (18, 76 + b, 420, 24),
                600..=606 => {
                    let i = id - 600;
                    (18, 106 + b + i as i32 * 28, 420, 24)
                }
                613 => (18, 314 + b, 420, 20),
                614 => (
                    18,
                    336 + b,
                    420.min(s.preview_width),
                    theme::preview_height(&window_text(c)),
                ),
                612 => (
                    18,
                    350 + b + theme::preview_height(&window_text(s.tray_preview)),
                    apply_w.max(115),
                    30,
                ),
                620 => (settings_x, 76 + b, (width - settings_x - 18).max(200), 22),
                621 => (settings_x, 148 + b, (width - settings_x - 18).max(200), 26),
                622 => (settings_x, 184 + b, 155, 30),
                623 => (settings_x + 165, 184 + b, 185, 30),
                657 => (
                    settings_x + 360,
                    184 + b,
                    (width - settings_x - 378).max(165),
                    30,
                ),
                624 => (settings_x, 224 + b, (width - settings_x - 18).max(200), 22),
                625 => (settings_x, 250 + b, (width - settings_x - 18).max(200), 26),
                626 => (settings_x, 282 + b, 175, 30),
                627 => (
                    settings_x + 185,
                    286 + b,
                    (width - settings_x - 203).max(160),
                    22,
                ),
                630 => (settings_x, 314 + b, (width - settings_x - 18).max(200), 20),
                631 => (settings_x, 336 + b, 185, 20),
                632 => (
                    settings_x + 190,
                    336 + b,
                    (width - settings_x - 208).max(150),
                    20,
                ),
                634 => (settings_x, 358 + b, 185, 20),
                653 => (
                    settings_x + 190,
                    358 + b,
                    (width - settings_x - 208).max(150),
                    20,
                ),
                635 => (settings_x, 382 + b, 138, 160),
                636 => (settings_x + 144, 382 + b, 138, 160),
                652 => (
                    settings_x + 288,
                    382 + b,
                    (width - settings_x - 306).max(130),
                    160,
                ),
                639 => (settings_x, 412 + b, 145, 22),
                638 => (
                    settings_x + 150,
                    410 + b,
                    (width - settings_x - 168).max(160),
                    24,
                ),
                649 => (settings_x, 438 + b, 145, 22),
                647 => (
                    settings_x + 150,
                    436 + b,
                    (width - settings_x - 230).max(120),
                    24,
                ),
                648 => (width - 74, 436 + b, 56, 24),
                651 => (settings_x, 464 + b, 145, 22),
                650 => (
                    settings_x + 150,
                    462 + b,
                    (width - settings_x - 280).max(120),
                    24,
                ),
                654 => (width - 124, 462 + b, 48, 24),
                655 => (width - 68, 462 + b, 48, 24),
                640..=646 => {
                    let i = (id - 640) as i32;
                    let col = i % 3;
                    let row = i / 3;
                    (settings_x + col * 155, 492 + b + row * 21, 150, 20)
                }
                660..=663 => {
                    let i = (id - 660 + 7) as i32;
                    let col = i % 3;
                    let row = i / 3;
                    (settings_x + col * 155, 492 + b + row * 21, 150, 20)
                }
                656 => (settings_x, 580 + b, 230, 28),
                670 => (settings_x, 616 + b, (width - settings_x - 18).max(200), 20),
                671 | 679 | 672 | 675 | 673 | 676 | 674 | 677 | 678 => {
                    let measure_ctrl = |ctrl_id: i32| -> i32 {
                        let txt = s
                            .controls
                            .iter()
                            .find(|(ch, _)| GetDlgCtrlID(*ch) == ctrl_id)
                            .map(|(ch, _)| window_text(*ch))
                            .unwrap_or_default();
                        let wide_txt: Vec<u16> = txt.encode_utf16().collect();
                        let dc = GetDC(None);
                        let prev = SelectObject(dc, HGDIOBJ(s.font.0));
                        let mut sz = SIZE::default();
                        let _ = GetTextExtentPoint32W(dc, &wide_txt, &mut sz);
                        SelectObject(dc, prev);
                        ReleaseDC(None, dc);
                        (sz.cx * 96 / s.dpi.max(1)) + 26
                    };
                    let right_edge = (width - 18).max(settings_x + 220);
                    let max_w = right_edge - settings_x;
                    let w671 = measure_ctrl(671).min((max_w - 24).max(160));
                    let tiers: [(i32, i32); 3] = [(672, 675), (673, 676), (674, 677)];
                    let mut tx = settings_x;
                    let mut ty = 662 + b;
                    let mut placements = [(0i32, 0i32, 0i32, 0i32); 6];
                    for (idx, &(cid, _)) in tiers.iter().enumerate() {
                        let cw = measure_ctrl(cid).min((max_w - 24).max(100));
                        let group_w = cw + 22;
                        if tx > settings_x && tx + group_w > right_edge {
                            tx = settings_x;
                            ty += 24;
                        }
                        placements[idx * 2] = (tx, ty, cw, 22);
                        placements[idx * 2 + 1] = (tx + cw + 2, ty + 2, 18, 18);
                        tx += group_w + 10;
                    }
                    match id {
                        671 => (settings_x, 638 + b, w671, 22),
                        679 => (settings_x + w671 + 4, 640 + b, 18, 18),
                        672 => placements[0],
                        675 => placements[1],
                        673 => placements[2],
                        676 => placements[3],
                        674 => placements[4],
                        677 => placements[5],
                        _ => (settings_x, ty + 26, max_w.max(200), 40),
                    }
                }
                680 => (
                    18,
                    398 + b + theme::preview_height(&window_text(s.tray_preview)),
                    420,
                    20,
                ),
                681..=684 => {
                    let slot = (id - 681) as i32;
                    let col = slot % 2;
                    let row = slot / 2;
                    let base_y = 422 + b + theme::preview_height(&window_text(s.tray_preview));
                    (18 + col * 204, base_y + row * 34, 196, 180)
                }
                400..=409 => legend_geometry(s, id - 400, width, height),
                _ => (0, 0, 0, 0),
            };
            let _ = MoveWindow(
                c,
                (x as f64 * k) as i32,
                (y as f64 * k) as i32,
                (w as f64 * k) as i32,
                (h as f64 * k) as i32,
                true,
            );
            let _ = ShowWindow(
                c,
                if (page == usize::MAX || page == s.page || (page == 4 && matches!(s.page, 0 | 2)))
                    && !((700..=702).contains(&id) && !banner_visible)
                    && !((400..=409).contains(&id)
                        && ((s.page == 2 && (s.mango_view || id >= 408))
                            || (s.page == 0
                                && !s
                                    .shared
                                    .lock()
                                    .unwrap_or_else(|p| p.into_inner())
                                    .config
                                    .monitor_charts
                                    .iter()
                                    .any(|c| c.series().contains(&(id - 400))))))
                    && !(s.page == 2 && id == 304 && s.copied_until.is_none())
                    && !(s.page == 2 && s.card_preview.is_some() && page != usize::MAX)
                {
                    SW_SHOW
                } else {
                    SW_HIDE
                },
            );
        }
        let _ = RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_ERASE | RDW_INVALIDATE | RDW_ALLCHILDREN,
        );
    }
}
pub(super) fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        let mut old = vec![0u16; GetWindowTextLengthW(hwnd).max(0) as usize + 1];
        let count = GetWindowTextW(hwnd, &mut old).max(0) as usize;
        if old[..count].iter().copied().eq(text.encode_utf16()) {
            return;
        }
        let text = wide(text);
        let _ = SetWindowTextW(hwnd, PCWSTR(text.as_ptr()));
    }
}
pub(super) fn window_text(hwnd: HWND) -> String {
    let mut text = [0u16; 128];
    let n = unsafe { GetWindowTextW(hwnd, &mut text) }.max(0) as usize;
    String::from_utf16_lossy(&text[..n])
}
pub(super) unsafe fn details_text(edit: HWND, text: &str) {
    unsafe {
        let mut previous = vec![0u16; GetWindowTextLengthW(edit).max(0) as usize + 1];
        let n = GetWindowTextW(edit, &mut previous).max(0) as usize;
        if previous[..n].iter().copied().eq(text.encode_utf16()) {
            return;
        }
        let top = send(edit, EM_GETFIRSTVISIBLELINE, WPARAM(0), LPARAM(0)).0;
        let (mut start, mut end) = (0u32, 0u32);
        send(
            edit,
            EM_GETSEL,
            WPARAM((&mut start as *mut u32) as usize),
            LPARAM((&mut end as *mut u32) as isize),
        );
        send(edit, WM_SETREDRAW, WPARAM(0), LPARAM(0));
        set_text(edit, text);
        send(
            edit,
            EM_SETSEL,
            WPARAM(start as usize),
            LPARAM(end as isize),
        );
        let now = send(edit, EM_GETFIRSTVISIBLELINE, WPARAM(0), LPARAM(0)).0;
        send(edit, EM_LINESCROLL, WPARAM(0), LPARAM(top - now));
        details_scrollbar(edit);
        send(edit, WM_SETREDRAW, WPARAM(1), LPARAM(0));
        let _ = InvalidateRect(Some(edit), None, false);
    }
}
unsafe fn details_scrollbar(edit: HWND) {
    unsafe {
        let mut rect = RECT::default();
        let _ = GetClientRect(edit, &mut rect);
        let dc = GetDC(Some(edit));
        let old = SelectObject(
            dc,
            HGDIOBJ(send(edit, WM_GETFONT, WPARAM(0), LPARAM(0)).0 as *mut _),
        );
        let mut metrics = TEXTMETRICW::default();
        let _ = GetTextMetricsW(dc, &mut metrics);
        SelectObject(dc, old);
        ReleaseDC(Some(edit), dc);
        let lines = send(edit, EM_GETLINECOUNT, WPARAM(0), LPARAM(0)).0 as i32;
        let needed = lines * (metrics.tmHeight + metrics.tmExternalLeading) > rect.bottom - 4;
        let visible = GetWindowLongPtrW(edit, GWL_STYLE) as u32 & WS_VSCROLL.0 != 0;
        if needed != visible {
            let _ = ShowScrollBar(edit, SB_VERT, needed);
        }
    }
}
struct Details {
    edit: HWND,
    font: HFONT,
    theme: Theme,
}
impl Drop for Details {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
        }
    }
}
pub(super) unsafe fn open_details(owner: HWND, s: &mut State) {
    unsafe {
        if IsWindow(Some(s.details_window)).as_bool() {
            let _ = ShowWindow(s.details_window, SW_RESTORE);
            let _ = SetForegroundWindow(s.details_window);
            return;
        }
        let instance = HINSTANCE(GetModuleHandleW(None).unwrap_or_default().0);
        let class = w!("stutter-watch-details");
        let _ = RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(details_proc),
            hInstance: instance,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        });
        let mut lf = LOGFONTW::default();
        GetObjectW(
            HGDIOBJ(s.font.0),
            std::mem::size_of::<LOGFONTW>() as i32,
            Some((&mut lf as *mut LOGFONTW).cast()),
        );
        let details = Box::new(Details {
            edit: HWND::default(),
            font: CreateFontIndirectW(&lf),
            theme: Theme::new(),
        });
        let raw = Box::into_raw(details);
        let title = wide(s.text.get("details"));
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            820 * s.dpi / 96,
            520 * s.dpi / 96,
            Some(owner),
            None,
            Some(instance),
            Some(raw.cast()),
        ) else {
            drop(Box::from_raw(raw));
            return;
        };
        (*raw).theme.titlebar(hwnd);
        theme::window_icon(hwnd);
        if let Ok(edit) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            w!(""),
            WS_CHILD
                | WS_VISIBLE
                | WS_VSCROLL
                | WS_TABSTOP
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
            12,
            12,
            100,
            100,
            Some(hwnd),
            None,
            Some(instance),
            None,
        ) {
            (*raw).edit = edit;
            send(edit, WM_SETFONT, WPARAM((*raw).font.0 as usize), LPARAM(1));
            s.details_edit = edit;
        }
        s.details_window = hwnd;
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let _ = MoveWindow((*raw).edit, 14, 14, r.right - 28, r.bottom - 28, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}
unsafe extern "system" fn details_proc(
    hwnd: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    unsafe {
        if message == WM_NCCREATE {
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                (*(lp.0 as *const CREATESTRUCTW)).lpCreateParams as isize,
            );
        }
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Details;
        if let Some(details) = ptr.as_mut() {
            match message {
                WM_SIZE => {
                    let mut r = RECT::default();
                    let _ = GetClientRect(hwnd, &mut r);
                    let _ = MoveWindow(
                        details.edit,
                        14,
                        14,
                        (r.right - 28).max(1),
                        (r.bottom - 28).max(1),
                        true,
                    );
                    details_scrollbar(details.edit);
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO => {
                    let m = &mut *(lp.0 as *mut MINMAXINFO);
                    m.ptMinTrackSize = POINT { x: 480, y: 300 };
                    return LRESULT(0);
                }
                WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                    let dc = HDC(wp.0 as *mut _);
                    SetTextColor(dc, theme::FOREGROUND);
                    SetBkColor(dc, theme::FIELD);
                    return LRESULT(details.theme.field.0 as isize);
                }
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    let mut p = PAINTSTRUCT::default();
                    let dc = BeginPaint(hwnd, &mut p);
                    let mut r = RECT::default();
                    let _ = GetClientRect(hwnd, &mut r);
                    FillRect(dc, &r, details.theme.background);
                    let _ = EndPaint(hwnd, &p);
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                    return DefWindowProcW(hwnd, message, wp, lp);
                }
                _ => {}
            }
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}
pub(super) fn budget_text(bytes: u64) -> String {
    let fraction = format!("{:06}", bytes % 1_000_000);
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() {
        (bytes / 1_000_000).to_string()
    } else {
        format!("{}.{fraction}", bytes / 1_000_000)
    }
}
