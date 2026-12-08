//! Logs go to `intercourse.log` in the data folder (shown in the app's
//! "Logs" screen) and, on Android, to logcat under the tag `Intercourse`.

use std::path::Path;
use std::sync::{Mutex, Once};

use tracing_subscriber::fmt::writer::MakeWriterExt;

static INIT: Once = Once::new();

pub fn init(data_dir: &Path) {
    INIT.call_once(|| {
        let path = data_dir.join("intercourse.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 1 << 20) {
            let _ = std::fs::rename(&path, data_dir.join("intercourse.old.log"));
        }
        let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) else { return };
        let writer = Mutex::new(file).and(|| logcat::Logcat);
        let _ = tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(false)
            .with_target(false)
            .with_max_level(tracing::Level::INFO)
            .try_init();
        std::panic::set_hook(Box::new(|p| tracing::error!("crashed: {p}")));
    });
}

#[cfg(target_os = "android")]
mod logcat {
    use std::ffi::{c_char, CString};
    use std::io;

    const INFO: i32 = 4;

    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: i32, tag: *const c_char, text: *const c_char) -> i32;
    }

    pub struct Logcat;

    impl io::Write for Logcat {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let text = String::from_utf8_lossy(buf).trim_end().replace('\0', " ");
            if let Ok(c) = CString::new(text) {
                // SAFETY: both strings are valid and NUL-terminated.
                unsafe { __android_log_write(INFO, c"Intercourse".as_ptr(), c.as_ptr()) };
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
}

#[cfg(not(target_os = "android"))]
mod logcat {
    /// Nowhere to send it off Android.
    pub struct Logcat;

    impl std::io::Write for Logcat {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
