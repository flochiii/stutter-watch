use super::{AnalysisResult, ComparisonResult, PUBLIC_FRAME_SOURCES};
use crate::model::MetricKey;

/// Sharing output intentionally omits paths, titles, metadata text and process/stream identities.
pub fn render_markdown(result: &AnalysisResult) -> String {
    use std::fmt::Write;
    let mut text = format!(
        "# Capture analysis\n\nSchema: {}. Target: {:.1} FPS. Telemetry samples: {}. Observed frame intervals: {}.\n\n",
        result.schema_version, result.target_fps, result.sample_count, result.frame_count
    );
    if let Some(stats) = &result.frame_statistics {
        text.push_str("| Metric | Value |\n| --- | ---: |\n");
        for (name, value) in [
            ("Observed FPS", stats.fps),
            ("p50 (ms)", stats.p50_ms),
            ("p95 (ms)", stats.p95_ms),
            ("p99 (ms)", stats.p99_ms),
            ("1% low (full window, FPS)", stats.low_1pct_fps),
            ("0.1% low (full window, FPS)", stats.low_01pct_fps),
            ("Budget breaches (%)", stats.budget_breach_pct),
        ] {
            if let Some(value) = value {
                let _ = writeln!(text, "| {name} | {value:.3} |");
            }
        }
        text.push('\n');
    } else {
        text.push_str("One per-frame interval population was not selected; overall frame percentiles and lows are unavailable.\n\n");
    }
    if !result.series.is_empty() {
        text.push_str("Per-series observations (work durations do not measure presentation or display cadence):\n\n| Source | Kind | Sampling | N | Mean (ms) | p95 (ms) | Max (ms) | FPS |\n| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |\n");
        let number = |value: Option<f64>| value.map_or_else(|| "n/a".into(), |v| format!("{v:.3}"));
        for series in &result.series {
            let source = if PUBLIC_FRAME_SOURCES.contains(&series.source.as_str()) {
                series.source.as_str()
            } else {
                "frame_provider"
            };
            let _ = writeln!(
                text,
                "| {source} | {:?} | {:?} | {} | {} | {} | {} | {} |",
                series.kind,
                series.sampling,
                series.statistics.sample_count,
                number(series.statistics.mean_ms),
                number(series.statistics.p95_ms),
                number(series.statistics.max_ms),
                number(series.statistics.fps)
            );
        }
        text.push('\n');
    }
    if let Some(stats) = result
        .frame_statistics
        .as_ref()
        .or_else(|| (result.series.len() == 1).then(|| &result.series[0].statistics))
    {
        text.push_str("Duration histogram of selected observations:\n\n| Duration (ms) | Count |\n| --- | ---: |\n");
        for bin in &stats.histogram {
            let range = bin.upper_ms.map_or_else(
                || format!("{:.3}+", bin.lower_ms),
                |upper| format!("{:.3} to <{upper:.3}", bin.lower_ms),
            );
            let _ = writeln!(text, "| {range} | {} |", bin.count);
        }
        text.push('\n');
    }
    if result.loss_counters_known {
        let _ = writeln!(
            text,
            "Source loss: {}. Completeness: {:?}.\n",
            result.source_loss, result.completeness
        );
    } else {
        text.push_str("Source loss: unknown. Completeness: Unknown.\n\n");
    }
    for finding in result.findings.iter().take(20) {
        let _ = writeln!(
            text,
            "- {:.3} s [{:?}, {:?}]: {}",
            finding.timestamp_ms / 1000.0,
            finding.time_basis,
            finding.level,
            finding.summary
        );
    }
    if !result.findings.is_empty() {
        text.push('\n');
    }
    for warning in result.warnings.iter().chain(result.limitations.iter()) {
        let _ = writeln!(text, "- {warning}");
    }
    if result.corrupt_lines > 0 || result.segments_failed > 0 {
        let _ = writeln!(
            text,
            "\n## Data integrity\n\n- Records read: {}\n- Corrupt lines skipped: {}\n- Segments read: {}\n- Segments failed: {}",
            result.records_read, result.corrupt_lines, result.segments_read, result.segments_failed
        );
    }
    text.push_str("\n---\nCaptured locally with Stutter Watch (no hooks, GPLv3)\n");
    text
}
pub fn render_comparison_markdown(result: &ComparisonResult) -> String {
    use std::fmt::Write;
    let mut text = "# Capture comparison\n\n| Metric | Before | After | Change | Change (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned();
    let number = |v: Option<f64>| v.map_or_else(|| "n/a".into(), |v| format!("{v:.3}"));
    for (key, change) in &result.metrics {
        let _ = writeln!(
            text,
            "| {key} | {} | {} | {} | {} |",
            number(change.before),
            number(change.after),
            number(change.absolute_change),
            number(change.relative_change_pct)
        );
    }
    text.push('\n');
    for warning in &result.warnings {
        let _ = writeln!(text, "- {warning}");
    }
    text
}

pub(super) fn localized_metric_name<'a>(key: &'a str, language: &str) -> &'a str {
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
    match key {
        "fps" => {
            if uk {
                "Середній FPS"
            } else if ru {
                "Средний FPS"
            } else {
                "Observed FPS"
            }
        }
        "p50_ms" => {
            if uk {
                "Медіана кадру p50 (мс)"
            } else if ru {
                "Медиана кадра p50 (мс)"
            } else {
                "Frame p50 (ms)"
            }
        }
        "p95_ms" => {
            if uk || ru {
                "95-й перцентиль p95 (мс)"
            } else {
                "Frame p95 (ms)"
            }
        }
        "p99_ms" => {
            if uk || ru {
                "99-й перцентиль p99 (мс)"
            } else {
                "Frame p99 (ms)"
            }
        }
        "low_1pct_fps" => {
            if uk {
                "1% low (усе вікно, FPS)"
            } else if ru {
                "1% low (всё окно, FPS)"
            } else {
                "1% low (full window, FPS)"
            }
        }
        "low_01pct_fps" => {
            if uk {
                "0.1% low (усе вікно, FPS)"
            } else if ru {
                "0.1% low (всё окно, FPS)"
            } else {
                "0.1% low (full window, FPS)"
            }
        }
        "max_frame_ms" => {
            if uk {
                "Найдовший кадр (мс)"
            } else if ru {
                "Макс. кадр (мс)"
            } else {
                "Max frame (ms)"
            }
        }
        "budget_breach_pct" => {
            if uk {
                "Вихід за бюджет кадру (%)"
            } else if ru {
                "Превышение бюджета (%)"
            } else {
                "Budget breaches (%)"
            }
        }
        "peak_cpu_pct" => {
            if uk {
                "Пік CPU (%)"
            } else if ru {
                "Пик CPU (%)"
            } else {
                "Peak CPU (%)"
            }
        }
        "peak_ram_used_pct" => {
            if uk {
                "Пік RAM (%)"
            } else if ru {
                "Пик RAM (%)"
            } else {
                "Peak RAM (%)"
            }
        }
        "peak_gpu_pct" => {
            if uk {
                "Пік GPU (%)"
            } else if ru {
                "Пик GPU (%)"
            } else {
                "Peak GPU (%)"
            }
        }
        "peak_collection_ms" => {
            if uk {
                "Пік витрат збору (мс)"
            } else if ru {
                "Пик затрат сбора (мс)"
            } else {
                "Peak collector cost (ms)"
            }
        }
        _ => key,
    }
}

pub fn render_localized_markdown(result: &AnalysisResult, language: &str) -> String {
    use std::fmt::Write;
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
    let title = if uk {
        "Аналіз запису"
    } else if ru {
        "Анализ записи"
    } else {
        "Capture analysis"
    };
    let mut text = if uk {
        format!(
            "# {title}\n\nЦільовий FPS: {:.1} · Вибірок телеметрії: {} · Інтервалів кадрів: {}.\n\n",
            result.target_fps, result.sample_count, result.frame_count
        )
    } else if ru {
        format!(
            "# {title}\n\nЦелевой FPS: {:.1} · Выборок телеметрии: {} · Интервалов кадров: {}.\n\n",
            result.target_fps, result.sample_count, result.frame_count
        )
    } else {
        format!(
            "# {title}\n\nTarget: {:.1} FPS · Telemetry samples: {} · Observed frame intervals: {}.\n\n",
            result.target_fps, result.sample_count, result.frame_count
        )
    };
    let metric_hdr = if uk {
        "Показник"
    } else if ru {
        "Показатель"
    } else {
        "Metric"
    };
    let val_hdr = if uk {
        "Значення"
    } else if ru {
        "Значение"
    } else {
        "Value"
    };

    // System situation & peaks from timeline (matches Incidents summary style)
    let peak = |key: &str| -> Option<f64> {
        result
            .timeline
            .iter()
            .filter_map(|p| p.metrics.get(key).copied())
            .reduce(f64::max)
    };
    let mean = |key: &str| -> Option<f64> {
        let vals: Vec<f64> = result
            .timeline
            .iter()
            .filter_map(|p| p.metrics.get(key).copied())
            .collect();
        (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64)
    };
    let mut sys_rows = Vec::new();
    if let (Some(avg), Some(mx)) = (
        mean(MetricKey::CpuPct.as_str()),
        peak(MetricKey::CpuPct.as_str()),
    ) {
        let lbl = if uk {
            "CPU (середнє / пік, %)"
        } else if ru {
            "CPU (среднее / пик, %)"
        } else {
            "CPU (mean / peak, %)"
        };
        sys_rows.push((lbl, format!("{avg:.1} / {mx:.1}")));
    }
    if let Some(mx) = peak(MetricKey::RamUsedPct.as_str()) {
        let lbl = if uk {
            "Пам’ять RAM (пік, %)"
        } else if ru {
            "Память RAM (пик, %)"
        } else {
            "Memory RAM (peak, %)"
        };
        sys_rows.push((lbl, format!("{mx:.1}")));
    }
    if let Some(mx) = peak("gpu_pct") {
        let lbl = if uk {
            "GPU (пік, %)"
        } else if ru {
            "GPU (пик, %)"
        } else {
            "GPU (peak, %)"
        };
        sys_rows.push((lbl, format!("{mx:.1}")));
    }
    if let Some(mx) = peak("disk_ms") {
        let lbl = if uk {
            "Затримка диска (пік, мс)"
        } else if ru {
            "Задержка диска (пик, мс)"
        } else {
            "Disk latency (peak, ms)"
        };
        sys_rows.push((lbl, format!("{mx:.2}")));
    }
    if let Some(mx) = peak("dpc_ms") {
        let lbl = if uk {
            "DPC/ISR (пік, мс)"
        } else if ru {
            "DPC/ISR (пик, мс)"
        } else {
            "DPC/ISR (peak, ms)"
        };
        sys_rows.push((lbl, format!("{mx:.2}")));
    }
    if !sys_rows.is_empty() {
        let _ = writeln!(text, "| {metric_hdr} | {val_hdr} |\n| --- | ---: |");
        for (lbl, val) in sys_rows {
            let _ = writeln!(text, "| {lbl} | {val} |");
        }
        text.push('\n');
    }

    if let Some(stats) = &result.frame_statistics {
        let _ = writeln!(text, "| {metric_hdr} | {val_hdr} |\n| --- | ---: |");
        for (key, value) in [
            ("fps", stats.fps),
            ("p50_ms", stats.p50_ms),
            ("p95_ms", stats.p95_ms),
            ("p99_ms", stats.p99_ms),
            ("low_1pct_fps", stats.low_1pct_fps),
            ("low_01pct_fps", stats.low_01pct_fps),
            ("budget_breach_pct", stats.budget_breach_pct),
        ] {
            if let Some(value) = value {
                let _ = writeln!(
                    text,
                    "| {} | {value:.3} |",
                    localized_metric_name(key, language)
                );
            }
        }
        text.push('\n');
    } else if uk {
        text.push_str(
            "Покадрових інтервалів у цьому записі немає (лише фонова телеметрія системи).\n\n",
        );
    } else if ru {
        text.push_str(
            "Покадровых интервалов в этой записи нет (только фоновая телеметрия системы).\n\n",
        );
    } else {
        text.push_str(
            "Per-frame intervals were not recorded in this capture (system telemetry only).\n\n",
        );
    }

    let loc = crate::i18n::Text::new(language);
    for finding in result.findings.iter().take(20) {
        let localized = match finding.summary.as_str() {
            "Elevated disk read latency was observed." => loc.get("finding_disk_read"),
            "Elevated disk write latency was observed." => loc.get("finding_disk_write"),
            "Elevated DPC CPU time was observed." => loc.get("finding_dpc"),
            "Elevated interrupt CPU time was observed." => loc.get("finding_isr"),
            "High GPU utilization was observed." => loc.get("finding_gpu"),
            "Hard page faults were observed by the event provider." => {
                loc.get("finding_hard_faults")
            }
            "This measurement coincided with a frame budget breach. Timing correlation does not establish causation." => {
                loc.get("finding_budget_coincided")
            }
            other => other,
        };
        let _ = writeln!(
            text,
            "- {:.1} s: {localized}",
            finding.timestamp_ms / 1000.0
        );
    }
    if result.loss_counters_known && result.source_loss > 0 {
        let msg = if uk {
            format!("\nВтрачено подій джерела: {}.", result.source_loss)
        } else if ru {
            format!("\nПотеряно событий источника: {}.", result.source_loss)
        } else {
            format!("\nSource events lost: {}.", result.source_loss)
        };
        text.push_str(&msg);
    }
    text.push_str("\n---\nCaptured locally with Stutter Watch (no hooks, GPLv3)\n");
    text
}

pub fn render_localized_comparison_markdown(result: &ComparisonResult, language: &str) -> String {
    use std::fmt::Write;
    let uk = language.starts_with("uk");
    let ru = language.starts_with("ru");
    let mut text = if uk {
        "# Порівняння записів\n\n| Показник | Базовий | Поточний | Різниця | Зміна (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned()
    } else if ru {
        "# Сравнение записей\n\n| Показатель | Базовый | Текущий | Разница | Изменение (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned()
    } else {
        "# Capture comparison\n\n| Metric | Baseline | Current | Change | Change (%) |\n| --- | ---: | ---: | ---: | ---: |\n".to_owned()
    };
    let na = if uk || ru { "н/д" } else { "n/a" };
    let number = |v: Option<f64>| v.map_or_else(|| na.into(), |v| format!("{v:.3}"));
    for (key, change) in &result.metrics {
        let _ = writeln!(
            text,
            "| {} | {} | {} | {} | {} |",
            localized_metric_name(key, language),
            number(change.before),
            number(change.after),
            number(change.absolute_change),
            number(change.relative_change_pct)
        );
    }
    text
}
