use super::*;
use crate::{
    assessment,
    config::Config,
    incident_analysis,
    model::{Memory, Sample, now_ms},
};
use serde_json::{Value, json};

#[test]
fn app_fps_is_not_the_display_refresh_rate_and_old_frames_are_not_recounted() {
    let mut t = FrameTracker::default();
    let data = "8333333\n1000000000 1000000000 999000000\n1033333333 1033333333 1032000000\n1066666666 1066666666 1065000000\n";
    let (fps, ms) = t.read("game", data, 1_100_000_000).unwrap();
    assert!((fps - 30.0).abs() < 0.01);
    assert!((ms - 33.3333).abs() < 0.01);
    assert!(t.read("game", data, 1_200_000_000).is_none());
    assert!(
        t.read(
            "other",
            "8333333\n0 0 0\n0 9223372036854775807 0",
            2_000_000_000
        )
        .is_none()
    );
}
#[test]
fn offline_library_works_without_recorder_and_import_cannot_traverse() {
    let temp = tempfile::tempdir().unwrap();
    let request = json!({"directory":temp.path(),"command":"list","payload":{}}).to_string();
    let output: Value = serde_json::from_str(&offline_command(&request).unwrap()).unwrap();
    assert!(output["captures"].is_array());
    for name in [
        "../secret.frames.json",
        "C:\\secret.frames.json",
        "/secret.frames.json",
    ] {
        let request =
            json!({"directory":temp.path(),"command":"import_frames","payload":{"path":name}})
                .to_string();
        assert!(offline_command(&request).is_err());
    }
}
#[test]
fn repeated_per_frame_poll_observations_are_persisted_once() {
    let temp = tempfile::tempdir().unwrap();
    let mut session = Session::open(&json!({"directory":temp.path()}).to_string()).unwrap();
    let now = now_ms();
    for n in 0..3 {
        let input = json!({"ts_ms":now+n*1000,"elapsed_ms":n*1000,"uptime_ms":n*1000,"interactive":true,"frame_observations":[{"timestamp_ms":now as f64,"time_basis":"unix_epoch","source":"gfxinfo","kind":"work_duration","duration_ms":22.0,"process_id":123,"stream_id":"com.example.game"}]});
        session.command("ingest", &input.to_string()).unwrap();
    }
    assert_eq!(
        session
            .history
            .iter()
            .map(|s| s.frames.observations.len())
            .sum::<usize>(),
        1
    );
    session.command("gap", "process_restart").unwrap();
    let input = json!({"ts_ms":now+4000,"elapsed_ms":4000,"uptime_ms":4000,"interactive":false,"frame_observations":[{"timestamp_ms":now+4000,"source":"gfxinfo","duration_ms":44.0}]});
    session.command("ingest", &input.to_string()).unwrap();
    assert!(
        session
            .history
            .back()
            .unwrap()
            .frames
            .observations
            .is_empty()
    );
}
#[test]
fn android_cached_ram_and_static_frame_gaps_are_not_desktop_incidents() {
    let mut s = Sample {
        interval_ms: 1000,
        android: Some(Metrics::default()),
        memory: Memory {
            total_bytes: 1000,
            used_bytes: 999,
            available_bytes: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(assessment::signals(&Config::default(), &s), 0);
    s.android.as_mut().unwrap().frame_ms = Some(1000.0);
    assert!(assessment::reasons(&Config::default(), &s).is_empty());
    s.android.as_mut().unwrap().deadline_misses = 1;
    s.android.as_mut().unwrap().frame_duration_ms = Some(24.0);
    assert!(assessment::reasons(&Config::default(), &s).is_empty());
    assert_eq!(
        assessment::signals(&Config::default(), &s),
        assessment::FRAME_JANK
    );
    s.android.as_mut().unwrap().frame_duration_ms = Some(150.0);
    assert_eq!(
        assessment::reasons(&Config::default(), &s),
        vec!["android_frame_jank"]
    );
    s.interactive = Some(false);
    assert_eq!(assessment::signals(&Config::default(), &s), 0);
}
#[test]
fn mobile_history_and_protected_mark_restore_after_service_restart() {
    let temp = tempfile::tempdir().unwrap();
    let open = json!({"directory":temp.path()}).to_string();
    let start = now_ms() - 60_000;
    let mut session = Session::open(&open).unwrap();
    for n in 0..45 {
        session.command("ingest", &json!({"ts_ms":start+n*1000,"elapsed_ms":n*1000,"uptime_ms":n*1000,"interactive":true,"ram_total_bytes":1000,"ram_available_bytes":400,"android":{"session_id":"test"}}).to_string()).unwrap();
        if n == 32 {
            session.command("mark", "").unwrap();
        }
    }
    session.finish().unwrap();
    drop(session);
    let mut restored = Session::open(&open).unwrap();
    let snapshot: Value = serde_json::from_str(&restored.command("snapshot", "").unwrap()).unwrap();
    assert_eq!(snapshot["points"].as_array().unwrap().len(), 45);
    let incidents: Value =
        serde_json::from_str(&restored.command("incidents", "").unwrap()).unwrap();
    assert!(incidents[0]["protected"].as_bool().unwrap());
    assert!(incidents[0]["complete"].as_bool().unwrap());
}
#[test]
fn external_trace_pressure_rotates_ordinary_history_but_keeps_marked_incidents() {
    let temp = tempfile::tempdir().unwrap();
    let open = json!({"directory":temp.path(),"budget_mb":10}).to_string();
    let start = now_ms() - 60_000;
    let mut session = Session::open(&open).unwrap();
    for n in 0..45 {
        session.command("ingest", &json!({"ts_ms":start+n*1000,"elapsed_ms":n*1000,"uptime_ms":n*1000,"interactive":true,"android":{"session_id":"budget-test"}}).to_string()).unwrap();
        if n == 32 {
            session.command("mark", "").unwrap();
        }
    }
    session.finish().unwrap();
    drop(session);
    let pressure =
        json!({"directory":temp.path(),"budget_mb":10,"external_ordinary_bytes":20_000_000})
            .to_string();
    let mut restored = Session::open(&pressure).unwrap();
    restored.recorder.barrier().unwrap();
    assert_eq!(restored.config.history.ordinary_budget_bytes, 0);
    let incidents: Value =
        serde_json::from_str(&restored.command("incidents", "").unwrap()).unwrap();
    assert!(
        incidents
            .as_array()
            .unwrap()
            .iter()
            .any(|incident| incident["protected"] == true && incident["complete"] == true)
    );
}
#[test]
fn mobile_incident_returns_localized_analysis_and_markdown() {
    let temp = tempfile::tempdir().unwrap();
    let open = json!({"directory": temp.path()}).to_string();
    let start = now_ms() - 60_000;
    let mut session = Session::open(&open).unwrap();
    for n in 0..45 {
        let thermal = if n == 20 { Some(3) } else { Some(0) };
        let low_mem = n == 20;
        let misses = if n == 20 { 2 } else { 0 };
        let frame_dur = if n == 20 { Some(145.0) } else { Some(16.0) };
        session
            .command(
                "ingest",
                &json!({
                    "ts_ms": start + n * 1000,
                    "elapsed_ms": n * 1000,
                    "uptime_ms": n * 1000,
                    "interactive": true,
                    "cpu_pct": 88.0,
                    "ram_total_bytes": 1000,
                    "ram_available_bytes": 300,
                    "android": {
                        "session_id": "analysis-test",
                        "target_package": "com.example.game",
                        "fps": 24.5,
                        "frame_source": "android_task_fps",
                        "fps_sample_elapsed_ms": n * 1000,
                        "frame_duration_ms": frame_dur,
                        "deadline_misses": misses,
                        "deadline_source": "frametimeline",
                        "thermal_status": thermal,
                        "low_memory": low_mem
                    }
                })
                .to_string(),
            )
            .unwrap();
    }
    session.finish().unwrap();
    drop(session);

    let mut reopened = Session::open(&open).unwrap();
    let incidents: Value =
        serde_json::from_str(&reopened.command("incidents", "").unwrap()).unwrap();
    let id = incidents[0]["id"].as_str().unwrap().to_owned();
    let detail: Value = serde_json::from_str(
        &reopened
            .command("incident", &json!({"id": id, "language": "uk"}).to_string())
            .unwrap(),
    )
    .unwrap();
    let analysis = &detail["analysis"];
    assert_eq!(analysis["has_suspects"], true);
    assert_eq!(analysis["severity"], "critical");
    assert!(
        analysis["peaks"]
            .as_str()
            .unwrap()
            .contains("FPS min: 24.5")
    );
    let md = analysis["share_markdown"].as_str().unwrap();
    assert!(md.chars().count() <= incident_analysis::SHARE_SUMMARY_MAX_CHARS);
    assert!(md.contains("com.example.game"));
    assert!(md.contains("https://github.com/flochiii/stutter-watch"));
    // String-only request remains backward compatible.
    let detail_en: Value = serde_json::from_str(
        &reopened
            .command("incident", &json!(id).to_string())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(detail_en["analysis"]["severity"], "critical");
}
