use super::*;
use stutter_watch::model::{Record, Sample};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

#[test]
fn opens_auto_selects_and_analyzes_recording() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("continuous-test.swlog");
    let s1 = Sample {
        ts_ms: 1_700_000_000_000,
        elapsed_ms: 1_000,
        cpu: stutter_watch::model::Cpu {
            usage_pct: Some(20.0),
            ..Default::default()
        },
        ..Default::default()
    };
    let s2 = Sample {
        ts_ms: 1_700_000_001_000,
        elapsed_ms: 2_000,
        cpu: stutter_watch::model::Cpu {
            usage_pct: Some(25.0),
            ..Default::default()
        },
        ..Default::default()
    };
    {
        use std::io::Write;
        let mut writer = stutter_watch::storage::SwlogWriter::new(
            std::fs::File::create(&raw).unwrap(),
            dir.path(),
        );
        writeln!(
            writer,
            "{}",
            serde_json::to_string(&Record::Sample(Box::new(s1))).unwrap()
        )
        .unwrap();
        writeln!(
            writer,
            "{}",
            serde_json::to_string(&Record::Sample(Box::new(s2))).unwrap()
        )
        .unwrap();
        writer.finish().unwrap();
    }

    let config = Config {
        logs_dir: dir.path().to_path_buf(),
        language: "uk".into(),
        ..Default::default()
    };
    let shared = Arc::new(Mutex::new(Dashboard::new(&config)));
    let (tx, _rx) = std::sync::mpsc::sync_channel(8);
    let hwnd = create(HWND::default(), shared, tx, false).unwrap();
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;
        let s = &mut *ptr;
        for _ in 0..100 {
            if s.work.poll() {
                if s.work.selected.is_none()
                    && let Some(first_id) = s.work.captures.first().and_then(|c| c["id"].as_str())
                {
                    let logs_dir = s
                        .shared
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .config
                        .logs_dir
                        .clone();
                    s.work.select(logs_dir, first_id.to_owned());
                }
                update(hwnd, s);
            }
            if s.work.selected.is_some() && !s.work.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            s.work.selected.is_some(),
            "auto-select failed: {}",
            s.work.error
        );
        let btn = GetDlgItem(Some(hwnd), 130).unwrap();
        assert!(IsWindowEnabled(btn).as_bool(), "Analyze button disabled");
        let _ = SendMessageW(
            hwnd,
            WM_COMMAND,
            Some(WPARAM((BN_CLICKED as usize) << 16 | 130)),
            Some(LPARAM(btn.0 as isize)),
        );
        for _ in 0..100 {
            if s.work.poll() {
                update(hwnd, s);
            }
            if !s.work.busy() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !s.work.report.is_empty(),
            "report empty, error={}",
            s.work.error
        );
        assert!(s.work.report.contains("Аналіз запису"));
        let _ = DestroyWindow(hwnd);
    }
}
