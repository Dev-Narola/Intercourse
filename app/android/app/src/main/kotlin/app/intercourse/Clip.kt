package app.intercourse

import android.app.Activity
import android.app.AlertDialog
import android.app.PendingIntent
import android.content.Intent
import android.content.res.Configuration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import android.widget.Toast

/**
 * Invisible: Android only lets the app with focus read the clipboard, so the
 * tile and the notification button open this for a moment, send, and close.
 */
class ClipActivity : Activity() {
    private var done = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        CoreService.start(this)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (!hasFocus || done) return
        done = true
        val sent = CoreHub.sendClipboard(this)
        Toast.makeText(this, if (sent) "Clipboard sent" else "Clipboard is empty", Toast.LENGTH_SHORT).show()
        finish()
    }
}

/** Quick Settings tile: "Send Clipboard". */
class ClipTileService : TileService() {
    override fun onStartListening() {
        qsTile?.apply {
            state = Tile.STATE_INACTIVE
            updateTile()
        }
    }

    override fun onClick() {
        val i = Intent(this, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (Build.VERSION.SDK_INT >= 34) {
            startActivityAndCollapse(PendingIntent.getActivity(this, 2, i, PendingIntent.FLAG_IMMUTABLE))
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(i)
        }
    }
}

/** "Share → Intercourse": text goes to the other devices' clipboards, files to a device. */
class ShareActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        CoreService.start(this)
        val uris = sharedUris(intent)
        if (uris.isEmpty()) {
            val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
            if (!text.isNullOrBlank()) {
                CoreHub.lastClip = text
                CoreHub.io.execute {
                    CoreHub.ensureStarted(this)
                    Native.localCopy(text)
                }
                toast("Sent to your devices' clipboards")
            }
            finish()
            return
        }
        CoreHub.io.execute {
            val online = try {
                CoreHub.onlineDevices(this)
            } catch (_: Exception) {
                emptyList()
            }
            runOnUiThread {
                when (online.size) {
                    0 -> {
                        toast("No devices connected")
                        finish()
                    }
                    1 -> send(online[0], uris)
                    else -> {
                        val night = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
                        val theme = if (night) android.R.style.Theme_DeviceDefault_Dialog_Alert else android.R.style.Theme_DeviceDefault_Light_Dialog_Alert
                        AlertDialog.Builder(this, theme)
                            .setTitle("Send to")
                            .setItems(online.map { it.second }.toTypedArray()) { _, which -> send(online[which], uris) }
                            .setOnCancelListener { finish() }
                            .show()
                    }
                }
            }
        }
    }

    private fun sharedUris(i: Intent): List<Uri> {
        val out = ArrayList<Uri>()
        when (i.action) {
            Intent.ACTION_SEND -> {
                val u = if (Build.VERSION.SDK_INT >= 33) {
                    i.getParcelableExtra(Intent.EXTRA_STREAM, Uri::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    i.getParcelableExtra(Intent.EXTRA_STREAM) as? Uri
                }
                u?.let { out += it }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                val list = if (Build.VERSION.SDK_INT >= 33) {
                    i.getParcelableArrayListExtra(Intent.EXTRA_STREAM, Uri::class.java)
                } else {
                    @Suppress("DEPRECATION")
                    i.getParcelableArrayListExtra(Intent.EXTRA_STREAM)
                }
                list?.let { out += it }
            }
        }
        return out
    }

    private fun send(device: Pair<String, String>, uris: List<Uri>) {
        CoreHub.io.execute {
            val reply = CoreHub.sendUris(this, device.first, uris)
            val err = CoreHub.errorOf(reply)
            runOnUiThread {
                toast(if (err == null) "Sending to ${device.second}" else "Couldn't send: $err")
                finish()
            }
        }
    }

    private fun toast(text: String) = Toast.makeText(applicationContext, text, Toast.LENGTH_SHORT).show()
}
