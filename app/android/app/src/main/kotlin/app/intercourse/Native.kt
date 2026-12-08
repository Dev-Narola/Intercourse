package app.intercourse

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

    @JvmStatic external fun stop()
}
