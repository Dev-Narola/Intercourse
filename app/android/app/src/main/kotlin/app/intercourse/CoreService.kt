package app.intercourse

import android.app.Notification
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.media.MediaScannerConnection
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import org.json.JSONObject
import java.io.File
import kotlin.concurrent.thread

/**
 * Keeps Intercourse running with the screen off: hosts the core, pumps its
 * events into notifications and the UI, and puts received text on the clipboard.
 */
class CoreService : Service() {
    companion object {
        fun start(ctx: Context) {
            try {
                ctx.startForegroundService(Intent(ctx, CoreService::class.java))
            } catch (e: Exception) {
                // Android refuses while the app is in the background on some versions.
                Log.w(CoreHub.TAG, "can't start the service now: $e")
            }
        }
    }

    @Volatile private var running = false
    private var multicast: WifiManager.MulticastLock? = null
    private val main = Handler(Looper.getMainLooper())
    private val phone by lazy { PhoneState(this) }

    /** Devices whose sound plays on this phone right now. */
    @Volatile private var playingFrom: List<String> = emptyList()

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        Notes.channels(this)
        goForeground(Notes.status(this, "Intercourse is starting", null))
        // Without this, many phones drop the broadcasts other devices use to find this one.
        multicast = getSystemService(WifiManager::class.java)?.createMulticastLock("intercourse")?.apply {
            setReferenceCounted(false)
            acquire()
        }
        running = true
        thread(name = "ic-events", isDaemon = true) { pump() }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int = START_STICKY

    /** Turned sideways (or folded): the PCs need the new screen size. */
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        Control.reportScreen(this)
    }

    override fun onDestroy() {
        running = false
        phone.stop()
        multicast?.let { if (it.isHeld) it.release() }
        thread(name = "ic-stop") { CoreHub.stop() }
        super.onDestroy()
    }

    private fun goForeground(n: Notification) {
        if (Build.VERSION.SDK_INT >= 29) {
            startForeground(Notes.ID_STATUS, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
        } else {
            startForeground(Notes.ID_STATUS, n)
        }
    }

    private fun pump() {
        while (running) {
            val err = CoreHub.ensureStarted(this) ?: break
            Notes.showStatus(this, "Intercourse couldn't start", err)
            Thread.sleep(10_000)
        }
        if (running) phone.start()
        refreshStatus()
        while (running) {
            val ev = try {
                Native.nextEvent(1000)
            } catch (e: Throwable) {
                Log.e(CoreHub.TAG, "event pump: $e")
                Thread.sleep(1000)
                null
            } ?: continue
            try {
                handle(ev)
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "event $ev: $e")
            }
        }
    }

    private fun handle(json: String) {
        val o = JSONObject(json)
        if (o.has("set_clipboard")) {
            val text = o.getString("set_clipboard")
            main.post { CoreHub.setClipboard(this, text) }
            return
        }
        if (o.has("input")) {
            Control.onInput(o.get("input"))
            return
        }
        val node = o.optJSONObject("node") ?: return
        CoreHub.dispatch(json)
        val kind = node.keys().next()
        val v = node.optJSONObject(kind)
        when (kind) {
            "PairPrompt" -> if (!MainActivity.visible && v != null) Notes.pair(this, v)
            "PairFinished" -> {
                v?.let { Notes.cancel(this, Notes.pairId(it.getLong("pair_id"))) }
                refreshStatus()
            }
            "FileOffer" -> if (!MainActivity.visible && v != null) Notes.fileOffer(this, v)
            "TransferFinished" -> v?.let { transferFinished(it) }
            "DeviceOnline", "DeviceOffline", "Unpaired" -> refreshStatus()
            "CameraWanted" -> v?.let { Cameras.wanted(this, it) }
            "ScreenWanted" -> v?.let { Screens.wanted(this, it) }
            "Sound" -> v?.optJSONArray("playing_from")?.let { arr ->
                val now = (0 until arr.length()).map { arr.getString(it) }
                if (now != playingFrom) {
                    playingFrom = now
                    refreshStatus()
                }
            }
        }
    }

    private fun refreshStatus() {
        CoreHub.io.execute {
            try {
                val online = CoreHub.onlineDevices(this)
                val title = when {
                    online.isNotEmpty() -> "Connected to " + online.joinToString(", ") { it.second }
                    CoreHub.names.isEmpty() -> "Ready to pair"
                    else -> "No devices connected"
                }
                val sound = playingFrom.map { CoreHub.names[it] ?: "your PC" }
                val text = when {
                    sound.isNotEmpty() -> "Playing sound from " + sound.joinToString(" and ")
                    online.isEmpty() && CoreHub.names.isEmpty() -> "Open Intercourse on another device on this Wi-Fi."
                    online.isEmpty() -> "Waiting for your devices on this Wi-Fi."
                    else -> null
                }
                if (running) Notes.showStatus(this, title, text)
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "status: $e")
            }
        }
    }

    private fun transferFinished(v: JSONObject) {
        val id = v.getLong("transfer_id")
        Notes.cancel(this, Notes.offerId(id))
        val from = CoreHub.names[v.getString("device")] ?: "your device"
        val incoming = v.getBoolean("incoming")
        if (!v.getBoolean("ok")) {
            if (!MainActivity.visible) {
                val title = if (incoming) "Couldn't receive from $from" else "Couldn't send to $from"
                Notes.simple(this, Notes.doneId(id), title, v.optString("message"))
            }
            return
        }
        if (!incoming) return
        val saved = v.optString("saved_to").takeIf { it.isNotEmpty() && it != "null" } ?: return
        val f = File(saved)
        if (f.isDirectory) {
            val since = System.currentTimeMillis() - 10 * 60_000
            val recent = f.listFiles()?.filter { it.isFile && it.lastModified() >= since }?.map { it.absolutePath } ?: emptyList()
            if (recent.isNotEmpty()) MediaScannerConnection.scanFile(this, recent.toTypedArray(), null, null)
            Notes.received(this, id, from, "${recent.size.coerceAtLeast(2)} files", null)
        } else {
            MediaScannerConnection.scanFile(this, arrayOf(saved), null) { _, uri ->
                Notes.received(this, id, from, f.name, uri)
            }
        }
    }
}
