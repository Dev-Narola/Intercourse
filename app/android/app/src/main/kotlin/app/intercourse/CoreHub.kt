package app.intercourse

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/** Shared by the service, the UI and the small activities: starting the core, talking to it, the clipboard. */
object CoreHub {
    const val TAG = "Intercourse"

    /** Requests can wait on the network: they run here, never on the main thread. */
    val io: ExecutorService = Executors.newFixedThreadPool(3) { r -> Thread(r, "ic-io").apply { isDaemon = true } }

    private val listeners = CopyOnWriteArraySet<(String) -> Unit>()

    @Volatile private var started = false

    /** Whether the core runs (Native calls other than start do nothing before). */
    val running: Boolean get() = started

    /** Device id -> name, refreshed with the status notification. */
    @Volatile var names: Map<String, String> = emptyMap()

    /** The last text that went through the clipboard either way, so it isn't sent back. */
    @Volatile var lastClip: String? = null

    /** Starts the core if it isn't running. Blocks briefly; call off the main thread. Null = running. */
    @Synchronized
    fun ensureStarted(ctx: Context): String? {
        if (started) return null
        val app = ctx.applicationContext
        Control.app = app
        val data = File(app.filesDir, "core").apply { mkdirs() }
        val err = Native.start(app, data.absolutePath, downloadsDir(app).absolutePath, deviceName(app))
        if (err == null) {
            started = true
            Native.setCameraSource(app.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY))
            Control.reportReady()
            Control.reportScreen(app, force = true)
        } else {
            Log.e(TAG, "core didn't start: $err")
        }
        return err
    }

    @Synchronized
    fun stop() {
        if (!started) return
        started = false
        Native.stop()
    }

    /** `IpcRequest` JSON -> `IpcReply` JSON, starting the core first if needed. */
    fun request(ctx: Context, json: String): String {
        ensureStarted(ctx)?.let { return JSONObject().put("Error", it).toString() }
        return Native.request(json)
    }

    /** The error text of a reply, or null if it isn't an error. */
    fun errorOf(reply: String): String? = try {
        val v = JSONObject(reply)
        if (v.has("Error")) v.getString("Error") else null
    } catch (_: Exception) {
        null
    }

    fun addListener(l: (String) -> Unit) = listeners.add(l)
    fun removeListener(l: (String) -> Unit) = listeners.remove(l)
    fun dispatch(json: String) = listeners.forEach { it(json) }

    /** Where received files go: Download/Intercourse, where the user can find them. */
    fun downloadsDir(ctx: Context): File {
        @Suppress("DEPRECATION")
        val shared = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "Intercourse")
        if (Build.VERSION.SDK_INT >= 30 && (shared.isDirectory || shared.mkdirs())) return shared
        return ctx.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS) ?: File(ctx.filesDir, "Download")
    }

    fun deviceName(ctx: Context): String {
        val n = try {
            Settings.Global.getString(ctx.contentResolver, Settings.Global.DEVICE_NAME)
        } catch (_: Exception) {
            null
        }
        return if (n.isNullOrBlank()) Build.MODEL ?: "Phone" else n
    }

    /** Text from another device goes onto this phone's clipboard. */
    fun setClipboard(ctx: Context, text: String) {
        lastClip = text
        val cm = ctx.getSystemService(ClipboardManager::class.java) ?: return
        cm.setPrimaryClip(ClipData.newPlainText("Intercourse", text))
    }

    /** Reads this phone's clipboard (only works while one of our activities has focus) and sends it. */
    fun sendClipboard(ctx: Context): Boolean {
        val cm = ctx.getSystemService(ClipboardManager::class.java) ?: return false
        val clip = cm.primaryClip ?: return false
        if (clip.itemCount == 0) return false
        val text = clip.getItemAt(0).coerceToText(ctx)?.toString().orEmpty()
        if (text.isEmpty()) return false
        lastClip = text
        io.execute {
            ensureStarted(ctx)
            Native.localCopy(text)
        }
        return true
    }

    /** Opens the files and hands them to the core. Returns the reply JSON. Call off the main thread. */
    fun sendUris(ctx: Context, device: String, uris: List<Uri>): String {
        ensureStarted(ctx)?.let { return JSONObject().put("Error", it).toString() }
        val files = JSONArray()
        for (uri in uris) {
            try {
                val pfd = openForSending(ctx, uri) ?: continue
                files.put(JSONArray().put(pfd.detachFd()).put(displayName(ctx, uri)))
            } catch (e: Exception) {
                Log.w(TAG, "can't open $uri: $e")
            }
        }
        if (files.length() == 0) return JSONObject().put("Error", "couldn't open the files").toString()
        return Native.sendFiles(device, files.toString())
    }

    /**
     * A descriptor the core can size and read. Some apps share a pipe instead
     * of a file (no size): that's copied to a temporary file first, which is
     * deleted at once; the open descriptor keeps it readable until sent.
     */
    private fun openForSending(ctx: Context, uri: Uri): ParcelFileDescriptor? {
        val pfd = ctx.contentResolver.openFileDescriptor(uri, "r") ?: return null
        if (pfd.statSize >= 0) return pfd
        val dir = File(ctx.cacheDir, "sending").apply { mkdirs() }
        val tmp = File.createTempFile("send", null, dir)
        try {
            ParcelFileDescriptor.AutoCloseInputStream(pfd).use { input ->
                tmp.outputStream().use { input.copyTo(it) }
            }
            return ParcelFileDescriptor.open(tmp, ParcelFileDescriptor.MODE_READ_ONLY)
        } finally {
            tmp.delete()
        }
    }

    private fun displayName(ctx: Context, uri: Uri): String {
        try {
            ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0)?.let { if (it.isNotBlank()) return it }
            }
        } catch (_: Exception) {
        }
        return uri.lastPathSegment?.substringAfterLast('/')?.takeIf { it.isNotBlank() } ?: "file"
    }

    /** Paired devices that are connected now, as (id, name). Call off the main thread. */
    fun onlineDevices(ctx: Context): List<Pair<String, String>> {
        val reply = JSONObject(request(ctx, "\"Devices\""))
        val list = reply.optJSONArray("Devices") ?: return emptyList()
        val out = ArrayList<Pair<String, String>>()
        val all = HashMap<String, String>()
        for (i in 0 until list.length()) {
            val d = list.getJSONObject(i)
            val info = d.getJSONObject("info")
            if (d.optBoolean("paired")) all[info.getString("id")] = info.getString("name")
            if (d.optBoolean("paired") && d.optBoolean("online")) out += info.getString("id") to info.getString("name")
        }
        names = all
        return out
    }
}
