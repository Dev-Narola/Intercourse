package app.intercourse

import android.app.DownloadManager
import android.content.Intent
import android.media.MediaScannerConnection
import android.net.Uri
import android.webkit.MimeTypeMap
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.io.RandomAccessFile

/** Hosts the Flutter UI. The core lives in [CoreService]; this only relays. */
class MainActivity : FlutterActivity() {
    companion object {
        /** While true, prompts show in the app instead of as notifications. */
        @Volatile var visible = false
        private const val PICK_FILES = 41
    }

    private var sink: EventChannel.EventSink? = null
    private val listener: (String) -> Unit = { json -> runOnUiThread { sink?.success(json) } }
    private var pendingSend: Pair<String, MethodChannel.Result>? = null
    private val prefs by lazy { getSharedPreferences("ic", MODE_PRIVATE) }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        CoreService.start(this)
        val messenger = flutterEngine.dartExecutor.binaryMessenger
        MethodChannel(messenger, "intercourse/core").setMethodCallHandler { call, result -> onCall(call, result) }
        EventChannel(messenger, "intercourse/events").setStreamHandler(object : EventChannel.StreamHandler {
            override fun onListen(arguments: Any?, events: EventChannel.EventSink) {
                sink = events
                CoreHub.addListener(listener)
            }

            override fun onCancel(arguments: Any?) {
                CoreHub.removeListener(listener)
                sink = null
            }
        })
    }

    override fun onResume() {
        super.onResume()
        visible = true
    }

    override fun onPause() {
        visible = false
        super.onPause()
    }

    override fun onDestroy() {
        CoreHub.removeListener(listener)
        super.onDestroy()
    }

    private fun onCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "request" -> {
                val json = call.arguments as String
                CoreHub.io.execute {
                    val reply = CoreHub.request(this, json)
                    runOnUiThread { result.success(reply) }
                }
            }
            "sendFiles" -> pickFiles(call.arguments as String, result)
            "sendClipboard" -> result.success(CoreHub.sendClipboard(this))
            "openFile" -> {
                openFile(call.arguments as String)
                result.success(null)
            }
            "openDownloads" -> {
                startSafe(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS))
                result.success(null)
            }
            "setupState" -> result.success(Setup.items(this))
            "fixSetup" -> {
                Setup.fix(this, call.arguments as String)
                result.success(null)
            }
            "getFlag" -> result.success(prefs.getBoolean(call.arguments as String, false))
            "setFlag" -> {
                val m = call.arguments as Map<*, *>
                prefs.edit().putBoolean(m["name"] as String, m["value"] as Boolean).apply()
                result.success(null)
            }
            "cameraState" -> result.success(CameraService.state())
            "stopCamera" -> {
                CameraService.stopByUser()
                result.success(null)
            }
            "screenState" -> result.success(ScreenService.state())
            "stopScreen" -> {
                ScreenService.stopByUser()
                result.success(null)
            }
            "viewScreen" -> {
                val device = call.arguments as String
                try {
                    startActivity(ScreenViewActivity.intent(this, device, CoreHub.names[device] ?: "the PC"))
                    result.success(null)
                } catch (e: Exception) {
                    result.error("view", e.message ?: "can't open the viewer", null)
                }
            }
            "appVersion" -> result.success(packageManager.getPackageInfo(packageName, 0).versionName)
            "shareLog" -> {
                shareLog()
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    private fun pickFiles(device: String, result: MethodChannel.Result) {
        pendingSend?.second?.success(null)
        pendingSend = device to result
        val pick = Intent(Intent.ACTION_OPEN_DOCUMENT)
            .addCategory(Intent.CATEGORY_OPENABLE)
            .setType("*/*")
            .putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(pick, PICK_FILES)
        } catch (e: Exception) {
            pendingSend = null
            result.error("picker", "This phone has no file picker", null)
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode != PICK_FILES) {
            @Suppress("DEPRECATION")
            super.onActivityResult(requestCode, resultCode, data)
            return
        }
        val (device, result) = pendingSend ?: return
        pendingSend = null
        val uris = ArrayList<Uri>()
        if (resultCode == RESULT_OK && data != null) {
            data.clipData?.let { c -> for (i in 0 until c.itemCount) uris += c.getItemAt(i).uri }
            if (uris.isEmpty()) data.data?.let { uris += it }
        }
        if (uris.isEmpty()) {
            result.success(null)
            return
        }
        CoreHub.io.execute {
            val reply = CoreHub.sendUris(this, device, uris)
            val err = CoreHub.errorOf(reply)
            runOnUiThread { if (err != null) result.error("send", err, null) else result.success(reply) }
        }
    }

    private fun openFile(path: String) {
        val f = File(path)
        if (f.isDirectory || !f.exists()) {
            startSafe(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS))
            return
        }
        MediaScannerConnection.scanFile(this, arrayOf(path), null) { _, uri ->
            runOnUiThread {
                if (uri == null) {
                    startSafe(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS))
                } else {
                    val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(f.extension.lowercase()) ?: "*/*"
                    val view = Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime)
                        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    startSafe(Intent.createChooser(view, f.name))
                }
            }
        }
    }

    private fun shareLog() {
        val log = File(File(filesDir, "core"), "intercourse.log")
        val text = if (!log.exists()) {
            "No log yet."
        } else {
            RandomAccessFile(log, "r").use { r ->
                val n = minOf(r.length(), 64L * 1024).toInt()
                r.seek(r.length() - n)
                val b = ByteArray(n)
                r.readFully(b)
                String(b, Charsets.UTF_8)
            }
        }
        val send = Intent(Intent.ACTION_SEND).setType("text/plain")
            .putExtra(Intent.EXTRA_SUBJECT, "Intercourse log")
            .putExtra(Intent.EXTRA_TEXT, text)
        startSafe(Intent.createChooser(send, "Share log"))
    }

    private fun startSafe(i: Intent) {
        try {
            startActivity(i)
        } catch (_: Exception) {
        }
    }
}
