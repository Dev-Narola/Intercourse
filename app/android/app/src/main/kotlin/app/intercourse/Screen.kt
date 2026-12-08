package app.intercourse

import android.app.Activity
import android.app.AlertDialog
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.SystemClock
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.Surface
import org.json.JSONObject
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.max
import kotlin.math.min

/*
 * This phone's screen on a PC (PRD F7).
 *
 * A PC asks (core event `ScreenWanted`). Android asks the user every time
 * ("Start recording or casting?"), so [ScreenAskActivity] puts its question
 * up: right away when the app is open, else from a notification. Then
 * [ScreenService] records the screen into a hardware H.264 encoder and hands
 * each encoded buffer to the core (Native.screenFrame), which sends it to the
 * PC. Sharing ends when the user taps Stop, the phone locks, the PC closes
 * its viewer, or Android ends the recording.
 */

/** What the PC asked for (the core's `ScreenOpts`): at most this many lines, this often. */
data class ShareOpts(val lines: Int, val fps: Int) {
    fun into(i: Intent): Intent = i.putExtra("lines", lines).putExtra("fps", fps)

    companion object {
        fun from(o: JSONObject) = ShareOpts(
            lines = o.optInt("max_height", 1080).coerceIn(240, 2160),
            fps = o.optInt("fps", 30).coerceIn(5, 60),
        )

        fun from(i: Intent) = ShareOpts(i.getIntExtra("lines", 1080), i.getIntExtra("fps", 30))
    }
}

/** Screen requests from the PCs: ask, start, change or stop. */
object Screens {
    const val DECLINED = "Not allowed on the phone."

    /** A `ScreenWanted` event from the core (on the event thread). */
    fun wanted(ctx: Context, v: JSONObject) {
        val device = v.getString("device")
        val name = v.optString("name").ifEmpty { "your PC" }
        val o = v.optJSONObject("opts")
        if (o == null) {
            // The PC closed its viewer (or went away), maybe before the user answered.
            Notes.cancel(ctx, Notes.screenAskId(device))
            ScreenAskActivity.dismissFor(device)
            ScreenService.stopFor(device)
            return
        }
        val opts = ShareOpts.from(o)
        val running = ScreenService.current
        if (running != null && running.device == device) {
            running.update(opts) // another quality: no new question
            return
        }
        askUser(ctx, device, name, opts, v.optBoolean("ask", true))
    }

    /**
     * Android's question needs an activity in front. The notification stays
     * as a way back if Android doesn't let the activity open from the
     * background (it does while the app is open or its accessibility service
     * runs); the activity removes it when it opens.
     */
    private fun askUser(ctx: Context, device: String, name: String, opts: ShareOpts, ask: Boolean) {
        if (!MainActivity.visible) Notes.screenAsk(ctx, device, name, opts, ask)
        if (MainActivity.visible || Control.service != null) {
            try {
                ctx.startActivity(ScreenAskActivity.intent(ctx, device, name, opts, ask))
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "can't open the screen question: $e")
                if (MainActivity.visible) Notes.screenAsk(ctx, device, name, opts, ask)
            }
        }
    }

    /** Tells the PC sharing stopped, or won't start, and why. */
    fun stopped(ctx: Context, device: String, message: String?) {
        val req = JSONObject().put(
            "ScreenStopped",
            JSONObject().put("device", device).put("message", message ?: JSONObject.NULL),
        )
        val app = ctx.applicationContext
        CoreHub.io.execute { CoreHub.request(app, req.toString()) }
    }

    /** The phone's whole screen in pixels, as it is held now. */
    fun size(ctx: Context): Pair<Int, Int>? {
        val display = ctx.getSystemService(DisplayManager::class.java)?.getDisplay(Display.DEFAULT_DISPLAY) ?: return null
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        display.getRealMetrics(dm)
        if (dm.widthPixels <= 0 || dm.heightPixels <= 0) return null
        return dm.widthPixels to dm.heightPixels
    }
}

/**
 * Records the screen for one PC. A foreground service of type
 * mediaProjection, with a "Stop" notification.
 */
class ScreenService : Service() {
    companion object {
        private const val STOP = "app.intercourse.SCREEN_STOP"

        @Volatile var current: ScreenService? = null
            private set

        /** After the user agreed: `code` and `consent` are Android's answer. */
        fun start(ctx: Context, device: String, name: String, opts: ShareOpts, code: Int, consent: Intent) {
            val i = opts.into(Intent(ctx, ScreenService::class.java))
                .putExtra("device", device)
                .putExtra("name", name)
                .putExtra("code", code)
                .putExtra("consent", consent)
            ctx.startForegroundService(i)
        }

        /** The PC closed its viewer. */
        fun stopFor(device: String) {
            val s = current ?: return
            s.main.post { if (s.device == device) s.finish(null) }
        }

        /** The user pressed Stop, in the app or the notification. */
        fun stopByUser() {
            val s = current ?: return
            s.main.post { s.finish("Stopped on the phone.") }
        }

        fun stopIntent(ctx: Context): PendingIntent = PendingIntent.getService(
            ctx, 4, Intent(ctx, ScreenService::class.java).setAction(STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        /** For the app: `{device}` while a PC sees the screen, else null. */
        fun state(): Map<String, Any>? {
            val d = current?.device ?: return null
            return mapOf("device" to d)
        }
    }

    private val main = Handler(Looper.getMainLooper())

    @Volatile var device: String? = null
        private set
    private var name = ""
    private var opts = ShareOpts(1080, 30)
    private var projection: MediaProjection? = null
    private var display: VirtualDisplay? = null
    private var encoder: ScreenEncoder? = null
    private var generation = 0
    private var wide = false

    /** Sharing stops when the phone locks (PRD F7.2): the screen going off is the sign. */
    private val screenOff = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context, intent: Intent) {
            if (device != null) finish("Sharing stopped: the phone was locked.")
        }
    }
    private var listening = false

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) {
            finish("Stopped on the phone.")
            return START_NOT_STICKY
        }
        val dev = intent?.getStringExtra("device")
        val consent = intent?.let { consentOf(it) }
        if (intent == null || dev == null || consent == null) {
            goForeground("your PC", recording = false)
            if (device == null) leave()
            return START_NOT_STICKY
        }
        val name = intent.getStringExtra("name") ?: "your PC"
        // Android wants the service in front, as a recording, before it hands over the screen.
        if (!goForeground(name, recording = true)) {
            Screens.stopped(this, dev, "Android didn't let the phone share its screen.")
            if (device == null) leave()
            return START_NOT_STICKY
        }
        val old = device
        if (old != null) {
            stopRecording()
            if (old != dev) Screens.stopped(this, old, "The phone's screen is now shared with $name.")
        }
        val p = try {
            getSystemService(MediaProjectionManager::class.java)?.getMediaProjection(intent.getIntExtra("code", 0), consent)
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "no screen recording: $e")
            null
        }
        if (p == null) {
            device = null
            Screens.stopped(this, dev, "Android didn't let the phone share its screen.")
            leave()
            return START_NOT_STICKY
        }
        device = dev
        this.name = name
        opts = ShareOpts.from(intent)
        current = this
        projection = p
        p.registerCallback(
            object : MediaProjection.Callback() {
                // The user stopped it from Android's own controls (or Android did).
                override fun onStop() {
                    if (projection === p) finish("Stopped on the phone.")
                }
            },
            main,
        )
        Notes.cancel(this, Notes.screenAskId(dev))
        if (!listening) {
            val filter = IntentFilter(Intent.ACTION_SCREEN_OFF)
            if (Build.VERSION.SDK_INT >= 33) registerReceiver(screenOff, filter, Context.RECEIVER_NOT_EXPORTED) else registerReceiver(screenOff, filter)
            listening = true
        }
        restart()
        return START_NOT_STICKY
    }

    @Suppress("DEPRECATION")
    private fun consentOf(i: Intent): Intent? =
        if (Build.VERSION.SDK_INT >= 33) i.getParcelableExtra("consent", Intent::class.java) else i.getParcelableExtra("consent")

    /** New options from the PC while sharing. */
    fun update(asked: ShareOpts) = main.post {
        if (device == null || asked == opts) return@post
        opts = asked
        restart()
    }

    /** Turned sideways: the picture goes the other way round too. */
    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        val (w, h) = Screens.size(this) ?: return
        if (device != null && (w > h) != wide) restart()
    }

    /** A new encoder for the screen as it is now; the virtual display moves over to it. */
    private fun restart() {
        val dev = device ?: return
        val (w, h) = Screens.size(this) ?: return finish("The phone's screen size is unknown.")
        wide = w > h
        val gen = ++generation
        display?.surface = null
        encoder?.stop()
        encoder = ScreenEncoder(
            applicationContext, dev, opts, w, h,
            onReady = { surface, ew, eh -> main.post { if (gen == generation) attach(surface, ew, eh, w) } },
            onEnd = { message -> main.post { if (gen == generation) finish(message) } },
        ).also { it.start() }
    }

    private fun attach(surface: Surface, w: Int, h: Int, screenW: Int) {
        val dpi = max(120, resources.displayMetrics.densityDpi * w / max(1, screenW))
        try {
            val d = display
            if (d == null) {
                // Android 14+ allows one virtual display per recording: later
                // sizes resize this one.
                display = projection?.createVirtualDisplay(
                    "Intercourse", w, h, dpi, DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, surface, null, null,
                ) ?: return finish("The phone couldn't share its screen.")
            } else {
                d.resize(w, h, dpi)
                d.surface = surface
            }
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "virtual display: $e")
            finish("The phone couldn't share its screen.")
        }
    }

    private fun stopRecording() {
        generation++
        encoder?.stop()
        encoder = null
        display?.release()
        display = null
        val p = projection
        projection = null
        try {
            p?.stop()
        } catch (_: Exception) {
        }
    }

    /** Ends sharing. `message` tells the PC why (null: it asked). */
    private fun finish(message: String?) {
        val dev = device
        stopRecording()
        device = null
        if (dev != null) Screens.stopped(this, dev, message)
        leave()
    }

    private fun leave() {
        if (current === this) current = null
        if (listening) {
            unregisterReceiver(screenOff)
            listening = false
        }
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        if (device != null) finish("Sharing stopped on the phone.")
        super.onDestroy()
    }

    /** False if Android refused (the service still answered startForegroundService). */
    private fun goForeground(name: String, recording: Boolean): Boolean {
        val n = Notes.screenOn(this, name)
        if (Build.VERSION.SDK_INT < 29) {
            startForeground(Notes.ID_SCREEN, n)
            return recording
        }
        if (recording) {
            try {
                startForeground(Notes.ID_SCREEN, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
                return true
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "screen service can't go foreground: $e")
            }
        }
        if (encoder == null) {
            try {
                startForeground(Notes.ID_SCREEN, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
            } catch (_: Exception) {
            }
        }
        return false
    }
}

/** The screen (through a virtual display) -> hardware H.264 encoder -> core, on a thread of its own. */
class ScreenEncoder(
    private val ctx: Context,
    private val device: String,
    private val opts: ShareOpts,
    private val screenW: Int,
    private val screenH: Int,
    private val onReady: (Surface, Int, Int) -> Unit,
    private val onEnd: (String?) -> Unit,
) {
    private val thread = HandlerThread("ic-screen").apply { start() }
    private val handler = Handler(thread.looper)
    private val ended = AtomicBoolean(false)
    private var codec: MediaCodec? = null
    private var input: Surface? = null
    private var lastKeyAsk = 0L
    private var rate: Adaptive? = null

    fun start() {
        handler.post {
            try {
                open()
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "screen encoder: $e")
                end("The phone couldn't record its screen: ${e.message ?: e.javaClass.simpleName}")
            }
        }
    }

    /** Stops without telling anyone (the service does). */
    fun stop() {
        ended.set(true)
        handler.post { release() }
        thread.quitSafely()
    }

    /** Stopped by itself: tells the service once. Null: the core said sharing is over. */
    private fun end(message: String?) {
        if (!ended.compareAndSet(false, true)) return
        handler.post { release() }
        thread.quitSafely()
        onEnd(message)
    }

    private fun open() {
        val (c, size) = makeEncoder() ?: return end("The phone can't encode its screen.")
        val (w, h) = size
        codec = c
        rate = Adaptive(bitrate(w, h))
        val surface = c.createInputSurface()
        input = surface
        c.start()
        // The PC learns the size first; frames before that are dropped.
        val started = JSONObject().put(
            "ScreenStarted",
            JSONObject().put("device", device).put("width", w).put("height", h),
        )
        CoreHub.errorOf(CoreHub.request(ctx, started.toString()))?.let { return end(it) }
        if (ended.get()) return
        Log.i(CoreHub.TAG, "sharing the screen at ${w}x$h")
        onReady(surface, w, h)
    }

    /**
     * Sizes to try, best first. "1080 lines" on a phone: the short side at
     * most 1080 and the long side at most 1920 (16:9 of it), then smaller.
     * Sides are multiples of 16, which every encoder takes; the picture
     * keeps its shape (the virtual display adds thin bars if needed).
     */
    private fun candidates(): List<Pair<Int, Int>> {
        val short = min(screenW, screenH).toDouble()
        val long = max(screenW, screenH).toDouble()
        var scale = min(1.0, min(opts.lines / short, opts.lines * 16.0 / 9.0 / long))
        val out = LinkedHashSet<Pair<Int, Int>>()
        repeat(5) {
            out += align(screenW * scale) to align(screenH * scale)
            scale *= 0.75
        }
        return out.toList()
    }

    private fun align(v: Double) = max(16, v.toInt() / 16 * 16)

    /** Sharp text needs more bits than a camera picture. */
    private fun bitrate(w: Int, h: Int) = (w.toLong() * h * opts.fps / 8).toInt().coerceIn(1_000_000, 10_000_000)

    private fun format(w: Int, h: Int, baseline: Boolean) =
        MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, bitrate(w, h))
            setInteger(MediaFormat.KEY_FRAME_RATE, opts.fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 5)
            // A still screen draws nothing: repeat the last picture now and
            // then, so a keyframe the PC asks for still comes.
            setLong(MediaFormat.KEY_REPEAT_PREVIOUS_FRAME_AFTER, 250_000L)
            if (Build.VERSION.SDK_INT >= 29) setFloat(MediaFormat.KEY_MAX_FPS_TO_ENCODER, opts.fps.toFloat())
            // Baseline: no B-frames (lower delay), and every decoder takes it.
            if (baseline) setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
        }

    /** A configured hardware encoder for the best size it takes. */
    private fun makeEncoder(): Pair<MediaCodec, Pair<Int, Int>>? {
        val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
        for ((w, h) in candidates()) {
            val name = list.findEncoderForFormat(format(w, h, baseline = false)) ?: continue
            val c = try {
                MediaCodec.createByCodecName(name)
            } catch (e: Exception) {
                continue
            }
            for (baseline in listOf(true, false)) {
                try {
                    c.setCallback(encoded, handler)
                    c.configure(format(w, h, baseline), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                    return c to (w to h)
                } catch (e: Exception) {
                    Log.w(CoreHub.TAG, "encoder $name at ${w}x$h: $e")
                    try {
                        c.reset()
                    } catch (_: Exception) {
                    }
                }
            }
            c.release()
        }
        return null
    }

    private val encoded = object : MediaCodec.Callback() {
        override fun onInputBufferAvailable(c: MediaCodec, index: Int) {} // fed by the virtual display

        override fun onOutputBufferAvailable(c: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            if (ended.get()) return
            try {
                val buf = c.getOutputBuffer(index)
                val r = if (buf != null && info.size > 0) {
                    Native.screenFrame(buf, info.offset, info.size, info.presentationTimeUs, info.flags)
                } else {
                    0
                }
                c.releaseOutputBuffer(index, false)
                if (r < 0) return end(null) // the PC closed it, or went away
                // Frames were dropped on the way: send fewer bits; more again once it keeps up.
                rate?.after(congested = (r and 2) != 0)?.let { bps ->
                    Log.i(CoreHub.TAG, "screen bitrate now ${bps / 1000} kbps")
                    c.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bps) })
                }
                if ((r and 1) != 0) askKeyframe(c)
            } catch (e: IllegalStateException) {
                // released meanwhile
            }
        }

        override fun onError(c: MediaCodec, e: MediaCodec.CodecException) {
            Log.w(CoreHub.TAG, "screen encoder: $e")
            end("The phone's video encoder failed.")
        }

        override fun onOutputFormatChanged(c: MediaCodec, format: MediaFormat) {}
    }

    /** The PC lost frames or a viewer joined: a keyframe lets it pick up. */
    private fun askKeyframe(c: MediaCodec) {
        val now = SystemClock.elapsedRealtime()
        if (now - lastKeyAsk < 300) return
        lastKeyAsk = now
        c.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
    }

    private fun release() {
        codec?.let {
            try {
                it.stop()
            } catch (_: Exception) {
            }
            it.release()
        }
        codec = null
        input?.release()
        input = null
    }
}

/**
 * "Share your screen with Desktop?" (when the user wants to be asked), then
 * Android's own question, then starts [ScreenService].
 */
class ScreenAskActivity : Activity() {
    companion object {
        private const val CAPTURE = 9
        private var showing: WeakReference<ScreenAskActivity>? = null

        fun intent(ctx: Context, device: String, name: String, opts: ShareOpts, ask: Boolean): Intent =
            opts.into(Intent(ctx, ScreenAskActivity::class.java))
                .putExtra("device", device)
                .putExtra("name", name)
                .putExtra("ask", ask)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)

        /** The PC gave up before the user answered. */
        fun dismissFor(device: String) {
            val a = showing?.get() ?: return
            a.runOnUiThread {
                if (a.device == device && !a.isFinishing) {
                    a.answered = true
                    a.finish()
                }
            }
        }
    }

    private var device = ""
    private var name = ""
    private var opts = ShareOpts(1080, 30)
    private var answered = false
    private var dialog: AlertDialog? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        showing = WeakReference(this)
        device = intent.getStringExtra("device") ?: return finish()
        name = intent.getStringExtra("name") ?: "your PC"
        opts = ShareOpts.from(intent)
        Notes.cancel(this, Notes.screenAskId(device))
        CoreService.start(this)
        if (savedInstanceState != null) return // Android's question is up already
        if (intent.getBooleanExtra("ask", true)) confirm() else capture()
    }

    private fun confirm() {
        val night = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        val theme = if (night) android.R.style.Theme_DeviceDefault_Dialog_Alert else android.R.style.Theme_DeviceDefault_Light_Dialog_Alert
        dialog = AlertDialog.Builder(this, theme)
            .setTitle("Share your screen with $name?")
            .setMessage("$name sees everything on this phone's screen until you stop it here or close it there.")
            .setPositiveButton("Share") { _, _ -> capture() }
            .setNegativeButton("Don't Share") { _, _ -> decline(Screens.DECLINED) }
            .setOnCancelListener { decline(Screens.DECLINED) }
            .show()
    }

    private fun capture() {
        val mpm = getSystemService(MediaProjectionManager::class.java) ?: return decline("This phone can't share its screen.")
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(mpm.createScreenCaptureIntent(), CAPTURE)
        } catch (e: Exception) {
            decline("This phone can't share its screen.")
        }
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        @Suppress("DEPRECATION")
        super.onActivityResult(requestCode, resultCode, data)
        if (requestCode != CAPTURE) return
        if (resultCode != RESULT_OK || data == null) return decline(Screens.DECLINED)
        answered = true
        try {
            ScreenService.start(this, device, name, opts, resultCode, data)
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "screen service: $e")
            Screens.stopped(this, device, "The phone couldn't start sharing its screen.")
        }
        finish()
    }

    private fun decline(message: String) {
        if (answered) return
        answered = true
        Screens.stopped(this, device, message)
        finish()
    }

    override fun onDestroy() {
        dialog?.dismiss()
        if (isFinishing && !answered && device.isNotEmpty()) Screens.stopped(this, device, Screens.DECLINED)
        if (showing?.get() === this) showing = null
        super.onDestroy()
    }
}

/**
 * A bitrate that backs off quickly when the network drops frames and creeps
 * back up while it keeps up (PRD F7.6): a busy 2.4 GHz hotspot gets fewer
 * bits, a quiet 5 GHz Wi-Fi the full rate. The same rule as the PC sharer's.
 */
class Adaptive(private val full: Int, private val now: () -> Long = { SystemClock.elapsedRealtime() }) {
    var bitrate = full
        private set
    private var lastCut = Long.MIN_VALUE / 2
    private var calmSince = now()

    /** After a frame was handed over: the bitrate to switch to, or null to keep it. */
    fun after(congested: Boolean): Int? {
        val t = now()
        if (congested) {
            calmSince = t
            if (t - lastCut < 1000 || bitrate <= full / 4) return null
            lastCut = t
            bitrate = max(full / 4, bitrate * 7 / 10)
            return bitrate
        }
        if (bitrate < full && t - calmSince >= 8000) {
            calmSince = t
            bitrate = min(full, bitrate * 5 / 4)
            return bitrate
        }
        return null
    }
}
