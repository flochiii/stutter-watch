//! Bounded, read-only hwmon attributes; raw voltage inputs retain their driver units.
//! https://docs.kernel.org/hwmon/sysfs-interface.html
use crate::model::{SensorReading, SensorReadings};
use std::path::Path;

fn awake(path: &Path, sys: &Path) -> bool {
    // Check the physical device and its parents before any sensor read. An unknown
    // state on a runtime-managed device is deliberately not treated as awake.
    for ancestor in path.ancestors().take(16) {
        if ancestor == sys {
            break;
        }
        let status = ancestor.join("power/runtime_status");
        if status.exists()
            && std::fs::read_to_string(status)
                .ok()
                .as_deref()
                .map(str::trim)
                != Some("active")
        {
            return false;
        }
    }
    true
}
fn channel(file: &str) -> Option<(&str, &str, f64)> {
    let (base, attr) = file.rsplit_once('_')?;
    let (prefix, digits) = base.split_at(base.find(|c: char| c.is_ascii_digit())?);
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if attr == "alarm" || file.ends_with("_crit_alarm") {
        return None;
    }
    match (prefix, attr) {
        ("temp", "input") => Some((base, "C", 1000.0)),
        ("power", "input" | "average") => Some((base, "W", 1_000_000.0)),
        ("freq", "input") => Some((base, "MHz", 1_000_000.0)),
        ("fan", "input") => Some((base, "RPM", 1.0)),
        ("in", "input") => Some((base, "mV", 1.0)),
        ("curr", "input") => Some((base, "mA", 1.0)),
        _ => None,
    }
}
pub fn collect(sys: &Path) -> SensorReadings {
    let mut output = SensorReadings {
        status: "unavailable: no readable hwmon channels; sleeping devices skipped".into(),
        ..Default::default()
    };
    let Ok(chips) = std::fs::read_dir(sys.join("class/hwmon")) else {
        return output;
    };
    let mut skipped = false;
    for chip in chips.flatten().take(32) {
        let Ok(path) = chip.path().canonicalize() else {
            continue;
        };
        let physical = path
            .join("device")
            .canonicalize()
            .unwrap_or_else(|_| path.clone());
        if !awake(&physical, sys) {
            skipped = true;
            continue;
        }
        let name = std::fs::read_to_string(path.join("name"))
            .ok()
            .map(|v| v.trim().chars().take(80).collect::<String>())
            .unwrap_or_else(|| chip.file_name().to_string_lossy().into_owned());
        let Ok(files) = std::fs::read_dir(&path) else {
            continue;
        };
        for file in files.flatten().take(256) {
            if output.readings.len() >= 128 {
                skipped = true;
                break;
            }
            let file_name = file.file_name().to_string_lossy().into_owned();
            let Some((base, unit, scale)) = channel(&file_name) else {
                continue;
            };
            if std::fs::read_to_string(path.join(format!("{base}_enable")))
                .ok()
                .as_deref()
                .map(str::trim)
                == Some("0")
            {
                continue;
            }
            // Recheck immediately before device I/O to narrow the suspend race.
            if !awake(&physical, sys) {
                skipped = true;
                break;
            }
            let Some(value) = std::fs::read_to_string(file.path())
                .ok()
                .and_then(|s| s.trim().parse::<i64>().ok())
                .map(|v| v as f64 / scale)
            else {
                continue;
            };
            let label = std::fs::read_to_string(path.join(format!("{base}_label")))
                .ok()
                .map(|s| s.trim().chars().take(80).collect::<String>())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| base.into());
            output.readings.push(SensorReading {
                source: format!("hwmon:{name}:{}", chip.file_name().to_string_lossy()),
                name: format!("{label} ({file_name})"),
                value,
                unit: unit.into(),
            });
        }
    }
    if !output.readings.is_empty() {
        output.status = if skipped {
            "active; partial (sleeping devices or channel bound)"
        } else {
            "active; driver-provided hwmon channels"
        }
        .into();
    }
    output
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_real_units_and_skips_suspended_runtime_devices() {
        let temp = tempfile::tempdir().unwrap();
        let chip = temp.path().join("class/hwmon/hwmon0");
        std::fs::create_dir_all(chip.join("power")).unwrap();
        std::fs::write(chip.join("name"), "fixture").unwrap();
        std::fs::write(chip.join("temp1_input"), "42500").unwrap();
        std::fs::write(chip.join("power1_average"), "12300000").unwrap();
        std::fs::write(chip.join("freq1_input"), "1500000000").unwrap();
        std::fs::write(chip.join("temp2_input"), "90000").unwrap();
        std::fs::write(chip.join("temp2_enable"), "0").unwrap();
        std::fs::write(chip.join("power/runtime_status"), "active").unwrap();
        let result = collect(temp.path());
        assert_eq!(result.readings.len(), 3);
        assert!(
            result
                .readings
                .iter()
                .any(|r| r.value == 42.5 && r.unit == "C")
        );
        assert!(
            result
                .readings
                .iter()
                .any(|r| r.value == 12.3 && r.unit == "W")
        );
        std::fs::write(chip.join("power/runtime_status"), "suspended").unwrap();
        assert!(collect(temp.path()).readings.is_empty());
    }
}
