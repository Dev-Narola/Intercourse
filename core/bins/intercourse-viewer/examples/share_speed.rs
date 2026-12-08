//! How fast this PC captures and encodes its main monitor, to pick sensible
//! sharing defaults: `cargo run --release --example share_speed [lines]`.

#[cfg(windows)]
fn main() {
    use ic_platform_windows::capture::{self, Capturer};
    use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, UsageType};
    use openh264::formats::{BgraSliceU8, YUVBuffer};
    use openh264::OpenH264API;
    use std::time::{Duration, Instant};

    let lines: u32 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(1080);
    capture::dpi_aware();
    let list = capture::monitors();
    let main = capture::pick(&list, 0).expect("a monitor");
    let mut cap = Capturer::new(main, lines).expect("capture");
    let (w, h) = (cap.width, cap.height);
    let bps = ((w * h) as f64 * 30.0 * 0.1).clamp(1e6, 1e7) as u32;
    let config = EncoderConfig::new()
        .usage_type(UsageType::ScreenContentRealTime)
        .bitrate(BitRate::from_bps(bps))
        .max_frame_rate(FrameRate::from_hz(30.0));
    let mut enc = Encoder::with_api_config(OpenH264API::from_source(), config).expect("encoder");
    let mut yuv = YUVBuffer::new(w, h);
    let (mut grab, mut convert, mut encode, mut bytes) =
        (Duration::ZERO, Duration::ZERO, Duration::ZERO, 0usize);
    let n = 60;
    for _ in 0..n {
        let t = Instant::now();
        let px = match cap.grab() {
            Ok(px) => px,
            Err(e) => {
                eprintln!("{e} (is this PC locked?)");
                return;
            }
        };
        grab += t.elapsed();
        let t = Instant::now();
        yuv.read_bgra8(BgraSliceU8::new(px, (w, h)));
        convert += t.elapsed();
        let t = Instant::now();
        bytes += enc.encode(&yuv).expect("encode").to_vec().len();
        encode += t.elapsed();
    }
    let ms = |d: Duration| d.as_secs_f64() * 1000.0 / n as f64;
    println!(
        "{}x{} from {}x{}: grab {:.1} ms, convert {:.1} ms, encode {:.1} ms per frame; {:.0} kB per frame",
        w,
        h,
        main.width,
        main.height,
        ms(grab),
        ms(convert),
        ms(encode),
        bytes as f64 / n as f64 / 1000.0
    );
    let total = ms(grab) + ms(convert) + ms(encode);
    println!("about {:.0} fps possible on one core", 1000.0 / total);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows only for now");
}
