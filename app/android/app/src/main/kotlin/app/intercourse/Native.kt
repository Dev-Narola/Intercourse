package app.intercourse

import java.nio.ByteBuffer

/** The Rust core (`libintercourse_android.so`). See core/crates/ic-platform-android. */
object Native {
    init {
        System.loadLibrary("intercourse_android")
    }

    /** Starts the core once. Null when running, else why it couldn't start. */
    @JvmStatic external fun start(dataDir: String, downloadsDir: String, deviceName: String): String?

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

    @JvmStatic external fun stop()
}
