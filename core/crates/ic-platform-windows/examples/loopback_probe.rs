//! Checks that capturing what the PC plays still works while its speakers are
//! muted (Intercourse mutes them while the sound plays on another device).
//! Plays a quiet 440 Hz tone for about two seconds.
//!
//!   cargo run -p ic-platform-windows --example loopback_probe

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use std::f32::consts::TAU;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use ic_core::audio::AudioBackend;
    use ic_platform_windows::sound;

    let audio = ic_audio::CpalAudio::new();
    let mut phase = 0f32;
    let _out = audio.open_output(Box::new(move |buf, fmt| {
        for frame in buf.chunks_mut(fmt.channels as usize) {
            frame.fill((phase.sin() * 1500.0) as i16);
            phase = (phase + TAU * 440.0 / fmt.rate as f32) % TAU;
        }
    }))?;
    let level = Arc::new(Mutex::new((0f64, 0u64)));
    let l = level.clone();
    let _cap = audio.capture_playback(Box::new(move |pcm, _| {
        let mut l = l.lock().unwrap();
        for &s in pcm {
            l.0 += (s as f64) * (s as f64);
        }
        l.1 += pcm.len() as u64;
    }))?;
    let rms = |level: &Mutex<(f64, u64)>| {
        let mut l = level.lock().unwrap();
        let r = if l.1 == 0 { 0.0 } else { (l.0 / l.1 as f64).sqrt() };
        *l = (0.0, 0);
        r
    };
    std::thread::sleep(Duration::from_millis(900));
    let playing = rms(&level);
    let was = sound::set_output_muted(true)?;
    std::thread::sleep(Duration::from_millis(900));
    let muted = rms(&level);
    sound::set_output_muted(was)?;
    println!("default output is headphones: {}", sound::output_is_headphones());
    println!("loopback level: {playing:.0} playing, {muted:.0} with speakers muted (was muted: {was})");
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
