//! Local-only MangoHud CSV conversion. Relative times never become system timestamps.
use crate::model::Record;
use anyhow::Result;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub fn header(path: &Path) -> Result<(String, u64)> {
    let input = File::open(path)?;
    let mut reader = BufReader::new(lz4_flex::frame::FrameDecoder::new(input));
    let mut line = String::new();
    for _ in 0..2 {
        line.clear();
        if reader.by_ref().take(16384).read_line(&mut line)? == 0 {
            break;
        }
        match serde_json::from_str(&line)? {
            Record::Format { .. } => continue,
            Record::ExternalLog {
                basename,
                imported_ms,
                ..
            } => return Ok((basename, imported_ms)),
            _ => anyhow::bail!("Not an imported recording"),
        }
    }
    anyhow::bail!("Not an imported recording")
}

/// Bound viewer memory while retaining short frame-time peaks in long logs.
pub fn reduce(points: &mut Vec<crate::dashboard::Point>) {
    if points.len() <= 6002 {
        return;
    }
    let mut reduced = Vec::with_capacity(points.len() / 2 + 2);
    for chunk in points.chunks(4) {
        let min = chunk
            .iter()
            .min_by(|a, b| {
                a.values[3]
                    .unwrap_or_default()
                    .total_cmp(&b.values[3].unwrap_or_default())
            })
            .unwrap();
        let max = chunk
            .iter()
            .max_by(|a, b| {
                a.values[3]
                    .unwrap_or_default()
                    .total_cmp(&b.values[3].unwrap_or_default())
            })
            .unwrap();
        let (first, second) = if min.ts <= max.ts {
            (min, max)
        } else {
            (max, min)
        };
        reduced.push(first.clone());
        if first.ts != second.ts {
            reduced.push(second.clone());
        }
    }
    *points = reduced;
}

pub fn import(source: &Path, root: &Path, reserve: u64) -> Result<PathBuf> {
    crate::capture_import::import(source, root, reserve)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_import_is_lossless_deduplicated_and_does_not_modify_input() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("frames.csv");
        let data = b"fps,frametime,elapsed\n60,16.67,0\n5,200,1000000000\n";
        std::fs::write(&input, data).unwrap();
        let root = temp.path().join("logs");
        let output = import(&input, &root, 0).unwrap();
        assert_eq!(header(&output).unwrap().0, "frames.csv");
        assert_eq!(import(&input, &root, 0).unwrap(), output);
        assert!(output.exists());
        assert_eq!(std::fs::read(&input).unwrap(), data);
        let mut frames = Vec::new();
        crate::report::read_records(&output, |r| {
            if let Record::Sample(sample) = r {
                frames.push((
                    sample.elapsed_ms,
                    sample.frames.fps,
                    sample.frames.observations[0].duration_ms,
                ));
            }
        })
        .unwrap();
        assert_eq!(
            frames,
            vec![(0, Some(60.0), 16.67), (1000, Some(5.0), 200.0)]
        );
        std::fs::write(&input, "bad header\n").unwrap();
        assert!(import(&input, &root, 0).is_err());
        assert_eq!(
            std::fs::read_dir(root.join("protected")).unwrap().count(),
            1
        );
    }
    #[test]
    fn imports_named_columns_and_keeps_relative_nanoseconds() {
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("named.csv");
        std::fs::write(
            &input,
            b"os,cpu\nLinux,CPU\nfps,frametime,elapsed\n60,16.67,1000000000\n5,200,2000000000\n",
        )
        .unwrap();
        let root = temp.path().join("logs");
        let output = import(&input, &root, 0).unwrap();
        let mut rows = Vec::new();
        crate::report::read_records(&output, |r| {
            if let Record::Sample(sample) = r {
                rows.push((
                    sample.elapsed_ms,
                    sample.frames.fps,
                    sample.frames.observations[0].duration_ms,
                ));
            }
        })
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1], (2000, Some(5.0), 200.0));
    }
    #[test]
    fn rejects_missing_header_nonfinite_and_reversed_time() {
        for text in [
            "fps,other\n1,2\n",
            "fps,frametime,elapsed\nNaN,2,1\n",
            "fps,frametime,elapsed\n1,2,4\n1,2,3\n",
        ] {
            let temp = tempfile::tempdir().unwrap();
            let input = temp.path().join("bad.csv");
            std::fs::write(&input, text).unwrap();
            let root = temp.path().join("logs");
            assert!(import(&input, &root, 0).is_err());
        }
    }
}
