//! Audio waveform peaks: decode, bucketize, and paint.
//!
//! [`compute_peaks`] is the pure core (max absolute sample per bucket).
//! [`decode_peaks_for_media`] runs `ffmpeg` on a background thread and
//! sends the result over an [`std::sync::mpsc`] channel; any failure
//! (spawn, read, non-zero exit) yields an empty `Vec` instead of an error
//! so callers can simply render nothing until peaks arrive.
//! [`render_waveform`] paints one centered bar per bucket, coloring bars
//! before the playhead (`progress01`) differently from those after it.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

use eframe::egui;

/// Bar color for the already-played portion (`progress01`).
pub const PLAYED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x34, 0xd3, 0x99);
/// Bar color for the not-yet-played portion.
pub const UNPLAYED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x8a, 0x94, 0xa6);

/// Splits `samples` into `buckets` contiguous ranges and returns the
/// maximum absolute value in each range.
///
/// The result always has exactly `buckets` entries (`buckets == 0` yields
/// an empty vec). Empty input yields `buckets` zeros. When
/// `buckets > samples.len()`, ranges are floor-partitioned
/// (`start = i * len / buckets`), so some buckets are empty (0.0) and
/// every sample still lands in exactly one bucket. `NaN` samples never
/// raise a peak (`f32::max` against the 0.0 seed drops them).
pub fn compute_peaks(samples: &[f32], buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    let n = samples.len();
    let mut peaks = vec![0.0_f32; buckets];
    if n == 0 {
        return peaks;
    }
    for (i, peak) in peaks.iter_mut().enumerate() {
        // u128 intermediates keep `i * n` from overflowing on any target.
        let start = (i as u128 * n as u128 / buckets as u128) as usize;
        let end = ((i as u128 + 1) * n as u128 / buckets as u128) as usize;
        let mut max = 0.0_f32;
        for &sample in &samples[start..end] {
            max = max.max(sample.abs());
        }
        *peak = max;
    }
    peaks
}

/// Decodes `path` to mono 8 kHz `f32le` samples with
/// `ffmpeg -v error -i <path> -ac 1 -ar 8000 -f f32le -`, reads all of
/// stdout, buckets the peaks, and sends them on a channel.
///
/// Runs on a spawned thread; the returned receiver yields exactly one
/// `Vec` (or disconnects if the send itself fails because the caller
/// dropped it). Every error — ffmpeg missing/failing to spawn, a decode
/// failure (non-zero exit), or a read error — sends an empty `Vec`.
pub fn decode_peaks_for_media(
    path: impl AsRef<Path> + Send + 'static,
    buckets: usize,
) -> Receiver<Vec<f32>> {
    let (tx, rx) = channel::<Vec<f32>>();
    let path = path.as_ref().to_path_buf();
    // Clone the sender so a spawn failure can still report `Vec::new()`
    // through the original handle instead of leaving `rx` disconnected.
    let thread_tx = tx.clone();
    let spawned = std::thread::Builder::new()
        .name("waveform-decode".to_string())
        .spawn(move || {
            let peaks = decode_peaks_blocking(&path, buckets);
            let _ = thread_tx.send(peaks);
        });
    if spawned.is_err() {
        let _ = tx.send(Vec::new());
    }
    rx
}

/// Synchronous decode behind [`decode_peaks_for_media`]; empty on error.
fn decode_peaks_blocking(path: &Path, buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    let mut command = Command::new("ffmpeg");
    command
        .args(["-v", "error", "-i"])
        .arg(path)
        .args(["-ac", "1", "-ar", "8000", "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW, like the rest of the desktop shell's spawns:
        // a console-less GUI process must not flash a terminal.
        command.creation_flags(0x0800_0000);
    }
    let output = match command.output() {
        Ok(output) if output.status.success() => output,
        _ => return Vec::new(),
    };
    let samples = samples_from_f32le(&output.stdout);
    compute_peaks(&samples, buckets)
}

/// Interprets `bytes` as little-endian `f32`s; a trailing partial sample
/// (fewer than 4 bytes, e.g. from a truncated stream) is dropped.
fn samples_from_f32le(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

/// Paints one vertically centered bar per peak across the available
/// width, in a rect `height` points tall spanning the remaining width.
///
/// A bar's played/unplayed color is chosen by comparing the bucket's
/// center fraction against `progress01` (clamped to `0.0..=1.0`; NaN
/// counts as 0.0). Peak magnitudes are clamped to `0.0..=1.0` for bar
/// height, with any non-zero peak getting at least a 1pt bar so quiet
/// audio stays visible. An empty `peaks` slice still allocates the
/// height so the surrounding layout does not collapse.
pub fn render_waveform(
    ui: &mut egui::Ui,
    peaks: &[f32],
    progress01: f32,
    height: f32,
) -> egui::Response {
    let height = if height.is_finite() {
        height.max(0.0)
    } else {
        0.0
    };
    let width = ui.available_width();
    let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    if peaks.is_empty() || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return response;
    }

    let progress = if progress01.is_finite() {
        progress01.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let painter = ui.painter();
    let slot_width = rect.width() / peaks.len() as f32;
    // Bars take 75% of their slot, leaving a 25% gutter between buckets.
    let bar_width = (slot_width * 0.75).min(slot_width);
    let center_y = rect.center().y;
    for (i, &peak) in peaks.iter().enumerate() {
        let amplitude = if peak.is_nan() {
            0.0
        } else {
            peak.abs().clamp(0.0, 1.0)
        };
        let mut bar_height = amplitude * rect.height();
        if amplitude > 0.0 && bar_height < 1.0 {
            bar_height = 1.0f32.min(rect.height());
        }
        if bar_height <= 0.0 || bar_width <= 0.0 {
            continue;
        }
        let center_fraction = (i as f32 + 0.5) / peaks.len() as f32;
        let color = if center_fraction <= progress {
            PLAYED_COLOR
        } else {
            UNPLAYED_COLOR
        };
        let x = rect.left() + i as f32 * slot_width + (slot_width - bar_width) / 2.0;
        let bar_rect = egui::Rect::from_min_size(
            egui::pos2(x, center_y - bar_height / 2.0),
            egui::vec2(bar_width, bar_height),
        );
        painter.rect_filled(bar_rect, egui::Rounding::ZERO, color);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn silence_is_all_zero_peaks() {
        let peaks = compute_peaks(&[0.0; 999], 7);
        assert_eq!(peaks, vec![0.0; 7]);
    }

    #[test]
    fn impulse_lands_in_exactly_one_bucket() {
        let mut samples = vec![0.0_f32; 100];
        samples[37] = -1.0; // negative: peak must use the absolute value
        let peaks = compute_peaks(&samples, 10);
        let mut expected = vec![0.0_f32; 10];
        expected[3] = 1.0;
        assert_eq!(peaks, expected);
    }

    #[test]
    fn peak_is_max_abs_within_each_bucket() {
        let samples = [0.1, -0.5, 0.2, -0.25, 0.75, -0.1, 0.0, 0.3];
        assert_eq!(compute_peaks(&samples, 4), vec![0.5, 0.25, 0.75, 0.3]);
    }

    #[test]
    fn length_edges() {
        // No buckets requested.
        assert!(compute_peaks(&[1.0, -1.0], 0).is_empty());
        // No samples: still one (zero) entry per bucket.
        assert_eq!(compute_peaks(&[], 4), vec![0.0; 4]);
        // Both empty.
        assert!(compute_peaks(&[], 0).is_empty());
        // Single sample, single bucket.
        assert_eq!(compute_peaks(&[-0.25], 1), vec![0.25]);
        // More buckets than samples: floor partition, empty buckets are 0.
        assert_eq!(
            compute_peaks(&[0.5, -0.25], 4),
            vec![0.0, 0.5, 0.0, 0.25]
        );
        // NaN never raises a peak above a real sample.
        assert_eq!(compute_peaks(&[f32::NAN, 0.5], 1), vec![0.5]);
    }

    #[test]
    fn f32le_conversion_drops_trailing_partial_sample() {
        let mut bytes = 0.5_f32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&(-0.25_f32).to_le_bytes());
        bytes.extend_from_slice(&[0xAA, 0xBB]); // partial third sample
        assert_eq!(samples_from_f32le(&bytes), vec![0.5, -0.25]);
        assert!(samples_from_f32le(&[]).is_empty());
    }

    #[test]
    fn decode_of_missing_file_sends_empty_vec() {
        // ffmpeg absent, or present-but-unable-to-open the path: either
        // way the channel must deliver an empty vec, never an error.
        let missing = PathBuf::from("waveform-definitely-missing-media.xyz");
        let rx = decode_peaks_for_media(missing, 8);
        let peaks = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("decode thread must send a result");
        assert!(peaks.is_empty());
    }
}
