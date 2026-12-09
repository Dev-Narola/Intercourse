package app.intercourse

import android.content.Context
import java.nio.ByteBuffer

/** The Rust core (`libintercourse_android.so`). See core/crates/ic-platform-android. */
object Native {
    init {
        System.loadLibrary("intercourse_android")
    }

    /** Starts the core once. Null when running, else why it couldn't start. */
    @JvmStatic external fun start(context: Context, dataDir: String, downloadsDir: String, deviceName: String): String?

    /** `IpcRequest` JSON in, `IpcReply` JSON out. May wait on the network: never call on the main thread. */
    @JvmStatic external fun request(json: String): String

    /** The next event as JSON (`{"node":{...}}` or `{"set_clipboard":"..."}`), or null after the timeout. */
    @JvmStatic external fun nextEvent(timeoutMs: Int): String?

    /** Text the user copied on this phone, for the other devices. */
    @JvmStatic external fun localCopy(text: String)

    /** Sends opened files: `[[fd, "name"], ...]`. Takes ownership of the descriptors. */
    @JvmStatic external fun sendFiles(device: String, filesJson: String): String

    /** This phone's state as `DeviceState` JSON (earbuds, battery, lock). Null on success, else the error. */
    @JvmStatic external fun setState(json: String): String?

    /** Whether this phone has a camera to offer the PCs. */
    @JvmStatic external fun setCameraSource(on: Boolean)

    /**
     * One output buffer of the H.264 encoder (direct, as MediaCodec gives it), read in place.
     * `flags` are MediaCodec's; `rotation` is degrees clockwise to show the picture upright.
     * True means: make a keyframe now.
     */
    @JvmStatic external fun videoFrame(buffer: ByteBuffer, offset: Int, size: Int, ptsUs: Long, flags: Int, rotation: Int): Boolean

    /**
     * Whether a PC's mouse and keyboard can work this phone: null when the
     * accessibility service runs, else why not, for the PC to show ("" = it's off).
     */
    @JvmStatic external fun setControlReady(whyNot: String?)

    /**
     * One output buffer of the encoder recording this phone's screen, as for [videoFrame].
     * -1: sharing ended, stop recording. Else bits: 1 = make a keyframe now,
     * 2 = the network dropped frames (send fewer bits).
     */
    @JvmStatic external fun screenFrame(buffer: ByteBuffer, offset: Int, size: Int, ptsUs: Long, flags: Int): Int

    /**
     * Asks a device for its screen (`optsJson`: `{"monitor":0,"max_height":1080,"fps":30}`).
     * Returns `{"id":5}` for [nextVideo], or `{"Error":"..."}`.
     */
    @JvmStatic external fun watchScreen(device: String, optsJson: String): String

    /**
     * The next thing to show, or null after the timeout. A frame is
     * `0, key, ptsUs (8 bytes, big-endian), rotation (2), H.264...`; anything else is
     * `1` and JSON: `"Waiting"`, `{"Started":{"width":..,"height":..}}` or `{"Stopped":{"message":".."}}`.
     */
    @JvmStatic external fun nextVideo(id: Long, timeoutMs: Int): ByteArray?

    /** Another quality or monitor for a picture being shown. Null on success, else the error. */
    @JvmStatic external fun videoOptions(id: Long, optsJson: String): String?

    /** The viewer closed. */
    @JvmStatic external fun unwatchVideo(id: Long)

    @JvmStatic external fun stop()
}
