//! Does capturing what this PC plays still work while its speakers are muted?
//! Plays a quiet tone for about three seconds and measures what the loopback
//! capture hears, first unmuted, then muted (the way sound is sent to another
//! device). Run: `cargo run -p intercourse-core --example loopback_mute`.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ic_audio::CpalAudio;
    use ic_core::audio::AudioBackend;
    use ic_platform_windows::sound::set_output_muted;

    let audio = CpalAudio::new();
    let mut phase = 0f32;
    let _tone = audio.open_output(Box::new(move |out, format| {
        let ch = format.channels.max(1) as usize;
        for frame in out.chunks_mut(ch) {
            let s = (phase.sin() * 1500.0) as i16; // quiet
            phase = (phase + 2.0 * std::f32::consts::PI * 440.0 / format.rate as f32)
                % (2.0 * std::f32::consts::PI);
            frame.fill(s);
        }
    }))?;
    let heard = Arc::new(Mutex::new((0f64, 0u64)));
    let sink = heard.clone();
    let _capture = audio.capture_playback(Box::new(move |pcm, _| {
        let mut h = sink.lock().unwrap();
        h.0 += pcm.iter().map(|&s| f64::from(s) * f64::from(s)).sum::<f64>();
        h.1 += pcm.len() as u64;
    }))?;
    let level = |label: &str| {
        *heard.lock().unwrap() = (0.0, 0);
        std::thread::sleep(Duration::from_millis(1200));
        let (sum, n) = *heard.lock().unwrap();
        let rms = if n == 0 { 0.0 } else { (sum / n as f64).sqrt() };
        println!("{label}: {n} samples captured, loudness {rms:.0}");
    };
    std::thread::sleep(Duration::from_millis(300));
    let was = set_output_muted(false)?;
    level("speakers on   ");
    set_output_muted(true)?;
    level("speakers muted");
    set_output_muted(was)?;
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
