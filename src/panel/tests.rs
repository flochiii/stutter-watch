use super::*;
#[test]
fn incidents_open_with_a_selection_and_keep_it_when_new_rows_arrive() {
    let a = PathBuf::from("incident-a.jsonl");
    let b = PathBuf::from("incident-b.jsonl");
    let new = PathBuf::from("incident-new.jsonl");
    assert_eq!(
        incident_selection(&[], &[a.clone(), b.clone()], -1),
        Some(0)
    );
    assert_eq!(
        incident_selection(
            &[a.clone(), b.clone()],
            &[new.clone(), a.clone(), b.clone()],
            1
        ),
        Some(2)
    );
    assert_eq!(incident_selection(&[a, b], &[new], 1), Some(0));
    assert_eq!(incident_selection(&[], &[], -1), None);
}
#[test]
fn short_alerts_keep_their_color_and_do_not_bridge_quiet_time() {
    let points = vec![
        Point {
            ts: 1000,
            values: [None; 10],
            alerts: crate::assessment::WINDOW,
            span_ms: 50,
        },
        Point {
            ts: 9000,
            values: [None; 10],
            alerts: crate::assessment::CPU_BUSY,
            span_ms: 500,
        },
    ];
    let delay = alert_bands(&points, &[4], 0, 10_000, 100);
    assert_eq!(delay.len(), 1);
    assert_eq!(delay[0].2, 2);
    assert!(delay[0].1 - delay[0].0 >= 2);
    let load = alert_bands(&points, &[0], 0, 10_000, 100);
    assert_eq!(load.len(), 1);
    assert_eq!(load[0].2, 1);
    assert!(delay[0].1 < load[0].0);
    assert!(alert_bands(&points, &[1], 0, 10_000, 100).is_empty());
}
#[test]
fn envelope_preserves_a_single_short_peak() {
    let points: Vec<_> = (0..1000)
        .map(|i| Point {
            ts: i,
            values: [Some(if i == 513 { 250.0 } else { 1.0 }); 10],
            alerts: 0,
            span_ms: 1,
        })
        .collect();
    let e = envelope(&points, 0, 0, 999, 10);
    assert_eq!(e.len(), 10);
    assert_eq!(e.iter().map(|v| v.2).max_by(f64::total_cmp), Some(250.0));
}
#[test]
fn renders_dark_incident_card_png() {
    let fonts = theme::Fonts::new();
    let font = fonts.font(crate::design::BODY_SIZE, 96, "en");
    let small = fonts.font(crate::design::SMALL_SIZE, 96, "en");
    let points = vec![
        Point {
            ts: 1_000,
            values: [
                Some(22.0),
                Some(61.0),
                None,
                Some(16.0),
                Some(12.0),
                None,
                None,
                None,
                Some(42.0),
                Some(35.0),
            ],
            alerts: 0,
            span_ms: 500,
        },
        Point {
            ts: 2_000,
            values: [
                Some(84.0),
                Some(64.0),
                None,
                Some(142.0),
                Some(165.0),
                None,
                None,
                None,
                Some(91.0),
                Some(68.0),
            ],
            alerts: crate::assessment::PRESENT,
            span_ms: 500,
        },
    ];
    let mut insight = crate::incident_analysis::IncidentInsight {
        flags: crate::assessment::PRESENT,
        start_ms: 1_000,
        end_ms: 2_000,
        samples: 2,
        ..Default::default()
    };
    insight
        .drivers
        .push(crate::incident_analysis::DriverCulprit {
            name: "nvlddmkm.sys".into(),
            unresolved: false,
            max_ms: 14.2,
            count: 1,
        });
    let card = unsafe {
        render_card_bytes(
            &points,
            None,
            Some(&insight),
            false,
            &Text::new("en"),
            font,
            small,
        )
        .unwrap()
    };
    unsafe {
        let _ = DeleteObject(HGDIOBJ(card.bitmap.0));
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteObject(HGDIOBJ(small.0));
    }
    assert_eq!(&card.png[..8], b"\x89PNG\r\n\x1a\n");
    assert!(card.png.len() > 2000);
    assert!(card.height >= 490);
}
