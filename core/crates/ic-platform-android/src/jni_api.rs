//! The JNI surface, matching this Kotlin declaration:
//!
//! ```kotlin
//! package app.intercourse
//! object Native {
//!     init { System.loadLibrary("intercourse_android") }
//!     @JvmStatic external fun start(context: Context, dataDir: String, downloadsDir: String, deviceName: String): String?
//!     @JvmStatic external fun request(json: String): String
//!     @JvmStatic external fun nextEvent(timeoutMs: Int): String?
//!     @JvmStatic external fun localCopy(text: String)
//!     @JvmStatic external fun sendFiles(device: String, filesJson: String): String
//!     @JvmStatic external fun setState(json: String): String?
//!     @JvmStatic external fun setCameraSource(on: Boolean)
//!     @JvmStatic external fun videoFrame(buffer: ByteBuffer, offset: Int, size: Int, ptsUs: Long, flags: Int, rotation: Int): Boolean
//!     @JvmStatic external fun setControlReady(whyNot: String?)
//!     @JvmStatic external fun screenFrame(buffer: ByteBuffer, offset: Int, size: Int, ptsUs: Long, flags: Int): Int
//!     @JvmStatic external fun watchScreen(device: String, optsJson: String): String
//!     @JvmStatic external fun nextVideo(id: Long, timeoutMs: Int): ByteArray?
//!     @JvmStatic external fun videoOptions(id: Long, optsJson: String): String?
//!     @JvmStatic external fun unwatchVideo(id: Long)
//!     @JvmStatic external fun stop()
//! }
//! ```
//!
//! Every entry point catches panics, so a bug in the core can't take the app down
//! through JNI.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use ic_proto::ipc::CameraFeed;
use jni::objects::{GlobalRef, JByteBuffer, JClass, JObject, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong, jstring, JNI_FALSE, JNI_TRUE};
use jni::JNIEnv;

use crate::{feed_bytes, logging, Bridge};

static BRIDGE: Mutex<Option<Arc<Bridge>>> = Mutex::new(None);

/// The app's `Context`, kept for as long as the process lives.
static APP_CONTEXT: OnceLock<GlobalRef> = OnceLock::new();

/// Lends the app's `Context` to libraries that call into Android on their own:
/// the audio output asks the `AudioManager` for its buffer sizes, and panics
/// (so no sound plays) when nobody shared a context. Called with `BRIDGE` held,
/// so it runs once.
fn share_app_context(env: &mut JNIEnv, context: &JObject) -> Result<()> {
    if APP_CONTEXT.get().is_some() {
        return Ok(());
    }
    let global = env.new_global_ref(context)?;
    let vm = env.get_java_vm()?;
    // SAFETY: the VM pointer is valid for the life of the process, and the global
    // reference lives in a static, so it outlives every use; the check above
    // (under the BRIDGE lock) keeps this to one call.
    unsafe {
        ndk_context::initialize_android_context(vm.get_java_vm_pointer().cast(), global.as_obj().as_raw().cast());
    }
    let _ = APP_CONTEXT.set(global);
    Ok(())
}

fn bridge() -> Result<Arc<Bridge>> {
    BRIDGE.lock().unwrap().clone().ok_or_else(|| anyhow!("Intercourse isn't started"))
}

fn guard<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err(anyhow!("the core crashed (see the log)")))
}

fn read(env: &mut JNIEnv, s: &JString) -> Result<String> {
    Ok(env.get_string(s)?.into())
}

fn to_java(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn error_json(e: &anyhow::Error) -> String {
    serde_json::json!({ "Error": format!("{e:#}") }).to_string()
}

/// `size` bytes at `offset` of a direct `ByteBuffer`, read in place.
fn with_direct<T>(
    env: &JNIEnv,
    buffer: &JByteBuffer,
    offset: jint,
    size: jint,
    f: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<T> {
    let addr = env.get_direct_buffer_address(buffer)?;
    let capacity = env.get_direct_buffer_capacity(buffer)?;
    let (offset, size) = (usize::try_from(offset)?, usize::try_from(size)?);
    if addr.is_null() || offset.checked_add(size).is_none_or(|end| end > capacity) {
        bail!("bad video buffer");
    }
    // SAFETY: a direct buffer of `capacity` bytes, which the app keeps (and
    // doesn't touch) until this call returns; the range is checked.
    f(unsafe { std::slice::from_raw_parts(addr.add(offset), size) })
}

/// Null when running (or already running), else the error message.
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_start<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    context: JObject<'l>,
    data_dir: JString<'l>,
    downloads: JString<'l>,
    name: JString<'l>,
) -> jstring {
    let result = guard(|| {
        let (data_dir, downloads, name) =
            (read(&mut env, &data_dir)?, read(&mut env, &downloads)?, read(&mut env, &name)?);
        let mut slot = BRIDGE.lock().unwrap();
        if slot.is_none() {
            logging::init(Path::new(&data_dir));
            if let Err(e) = share_app_context(&mut env, &context) {
                tracing::warn!("sound may not play: could not share the app context: {e:#}");
            }
            *slot = Some(Arc::new(Bridge::start(Path::new(&data_dir), Path::new(&downloads), &name)?));
        }
        Ok(())
    });
    match result {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => {
            tracing::error!("start failed: {e:#}");
            to_java(&mut env, &format!("{e:#}"))
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_request<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    json: JString<'l>,
) -> jstring {
    let reply = guard(|| {
        let json = read(&mut env, &json)?;
        Ok(bridge()?.request_json(&json))
    })
    .unwrap_or_else(|e| error_json(&e));
    to_java(&mut env, &reply)
}

/// The next event as JSON, or null after `timeout_ms` (or if not started).
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_nextEvent<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    timeout_ms: jint,
) -> jstring {
    let event = guard(|| {
        let b = bridge()?;
        let wait = Duration::from_millis(timeout_ms.max(0) as u64);
        Ok(b.next_event(wait).map(|e| serde_json::to_string(&e)).transpose()?)
    });
    match event {
        Ok(Some(json)) => to_java(&mut env, &json),
        Ok(None) => std::ptr::null_mut(),
        Err(_) => {
            // Not started (or stopping): don't spin.
            std::thread::sleep(Duration::from_millis(timeout_ms.clamp(0, 1000) as u64));
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_localCopy<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    text: JString<'l>,
) {
    let _ = guard(|| {
        let text = read(&mut env, &text)?;
        bridge()?.local_copy(text);
        Ok(())
    });
}

#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_sendFiles<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    device: JString<'l>,
    files_json: JString<'l>,
) -> jstring {
    let reply = guard(|| {
        let (device, files) = (read(&mut env, &device)?, read(&mut env, &files_json)?);
        Ok(bridge()?.send_files_json(&device, &files))
    })
    .unwrap_or_else(|e| error_json(&e));
    to_java(&mut env, &reply)
}

/// The phone's state as `DeviceState` JSON. Null on success, else the error.
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_setState<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    json: JString<'l>,
) -> jstring {
    let result = guard(|| {
        let json = read(&mut env, &json)?;
        bridge()?.set_state_json(&json)
    });
    match result {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => to_java(&mut env, &format!("{e:#}")),
    }
}

#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_setCameraSource<'l>(
    _env: JNIEnv<'l>,
    _class: JClass<'l>,
    on: jboolean,
) {
    let _ = guard(|| {
        bridge()?.set_camera_source(on != JNI_FALSE);
        Ok(())
    });
}

/// One encoder output buffer (a direct `ByteBuffer`, as `MediaCodec` gives
/// it): read in place, no copy on the Kotlin side. True = make a keyframe.
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_videoFrame<'l>(
    env: JNIEnv<'l>,
    _class: JClass<'l>,
    buffer: JByteBuffer<'l>,
    offset: jint,
    size: jint,
    pts_us: jlong,
    flags: jint,
    rotation: jint,
) -> jboolean {
    let result = guard(|| {
        let b = bridge()?;
        with_direct(&env, &buffer, offset, size, |data| {
            Ok(b.video_buffer(data, pts_us.max(0) as u64, flags, rotation.rem_euclid(360) as u16))
        })
    });
    if matches!(result, Ok(true)) {
        JNI_TRUE
    } else {
        JNI_FALSE
    }
}

/// Null: the accessibility service takes a PC's mouse and keyboard now.
/// Else why it can't, for the PC to show ("" = the service is off).
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_setControlReady<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    why_not: JString<'l>,
) {
    let _ = guard(|| {
        let why_not = if why_not.is_null() { None } else { Some(read(&mut env, &why_not)?) };
        bridge()?.set_control_ready(why_not);
        Ok(())
    });
}

#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_stop<'l>(_env: JNIEnv<'l>, _class: JClass<'l>) {
    let _ = guard(|| {
        let b = BRIDGE.lock().unwrap().take();
        if let Some(b) = b {
            b.stop();
        }
        Ok(())
    });
}

/// One output buffer of the encoder recording this phone's screen (direct,
/// as `MediaCodec` gives it). -1: sharing ended, stop recording. Else bits:
/// 1 = make a keyframe now, 2 = the network dropped frames (send fewer bits).
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_screenFrame<'l>(
    env: JNIEnv<'l>,
    _class: JClass<'l>,
    buffer: JByteBuffer<'l>,
    offset: jint,
    size: jint,
    pts_us: jlong,
    flags: jint,
) -> jint {
    let result = guard(|| {
        let b = bridge()?;
        with_direct(&env, &buffer, offset, size, |data| b.screen_buffer(data, pts_us.max(0) as u64, flags))
    });
    match result {
        Ok(ack) => jint::from(ack.keyframe) | (jint::from(ack.congested) << 1),
        Err(_) => -1,
    }
}

/// Asks a device for its screen: `{"id":5}` to read with `nextVideo`, or
/// `{"Error":"..."}`. `optsJson` is a `ScreenOpts`
/// (`{"monitor":0,"max_height":1080,"fps":30}`).
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_watchScreen<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    device: JString<'l>,
    opts_json: JString<'l>,
) -> jstring {
    let reply = guard(|| {
        let (device, opts) = (read(&mut env, &device)?, read(&mut env, &opts_json)?);
        let opts = serde_json::from_str(&opts)?;
        let id = bridge()?.watch_screen(&device, opts)?;
        Ok(serde_json::json!({ "id": id }).to_string())
    })
    .unwrap_or_else(|e| error_json(&e));
    to_java(&mut env, &reply)
}

/// The next frame or state of a picture being shown (see
/// `ic_platform_android::feed_bytes`), or null after `timeoutMs`.
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_nextVideo<'l>(
    env: JNIEnv<'l>,
    _class: JClass<'l>,
    id: jlong,
    timeout_ms: jint,
) -> jbyteArray {
    let next = guard(|| {
        let wait = Duration::from_millis(timeout_ms.max(0) as u64);
        Ok(bridge()?.next_video(id as u64, wait))
    })
    .unwrap_or_else(|e| Some(CameraFeed::Stopped { message: format!("{e:#}") }));
    match next {
        Some(f) => env.byte_array_from_slice(&feed_bytes(f)).map(|a| a.into_raw()).unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

/// New options for a picture being shown. Null on success, else the error.
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_videoOptions<'l>(
    mut env: JNIEnv<'l>,
    _class: JClass<'l>,
    id: jlong,
    opts_json: JString<'l>,
) -> jstring {
    let result = guard(|| {
        let opts = serde_json::from_str(&read(&mut env, &opts_json)?)?;
        bridge()?.video_options(id as u64, opts)
    });
    match result {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => to_java(&mut env, &format!("{e:#}")),
    }
}

/// The viewer closed.
#[no_mangle]
pub extern "system" fn Java_app_intercourse_Native_unwatchVideo<'l>(_env: JNIEnv<'l>, _class: JClass<'l>, id: jlong) {
    let _ = guard(|| {
        bridge()?.unwatch(id as u64);
        Ok(())
    });
}
