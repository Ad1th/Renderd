//! Capture system audio and report its observed rate and peak level.

#[cfg(target_os = "macos")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use renderd_sc_sys::{AudioStream, ContentFilter, ScreenRecordingPermission};

    if !ScreenRecordingPermission::check().is_granted() {
        return Err("Screen Recording permission is required".into());
    }
    let seconds = std::env::args()
        .nth(1)
        .map_or(Ok(1), |s| s.parse::<u64>())?;
    let stats = Arc::new(Mutex::new((0_u64, 0_i32)));
    let callback_stats = Arc::clone(&stats);
    let filter = ContentFilter::main_display()?;
    let stream = AudioStream::new(
        &filter,
        48_000,
        2,
        Box::new(move |samples| {
            let mut stats = callback_stats
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            stats.0 += samples.len() as u64;
            for &sample in samples {
                stats.1 = stats.1.max(i32::from(sample).abs());
            }
        }),
    )?;
    stream.start()?;
    let started = Instant::now();
    std::thread::sleep(Duration::from_secs(seconds));
    stream.stop()?;
    let elapsed = started.elapsed().as_secs_f64();
    let (samples, peak) = *stats.lock().unwrap_or_else(PoisonError::into_inner);
    let dbfs = 20.0 * (f64::from(peak) / 32768.0).log10();
    #[allow(clippy::cast_precision_loss)]
    let frames_per_second = samples as f64 / 2.0 / elapsed;
    println!(
        "Samples: {samples}, frames/second: {frames_per_second:.0}, peak: {peak} ({dbfs:.2} dBFS)"
    );
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Audio capture is unsupported on this platform");
}
