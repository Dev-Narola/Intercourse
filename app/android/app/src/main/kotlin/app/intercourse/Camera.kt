package app.intercourse

import android.Manifest
import android.annotation.SuppressLint
import android.app.Activity
import android.app.AlertDialog
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.hardware.camera2.CameraAccessException
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.os.SystemClock
import android.util.Log
import android.util.Range
import android.util.Size
import android.view.OrientationEventListener
import android.view.Surface
import org.json.JSONObject
import java.lang.ref.WeakReference
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs

/*
 * This phone's camera (and mic) on a PC (PRD F6).
 *
 * A PC asks (core event `CameraWanted`). If the user said "Ask", or Android
 * still needs its permissions, [CameraActivity] asks: in the app, or from a
 * notification. Then [CameraService] runs the camera into a hardware H.264
 * encoder and hands each encoded buffer to the core (Native.videoFrame),
 * which sends it to the PC. The mic is recorded by the core itself.
 */

/** What a PC asked for (the core's `CameraOpts`). */
data class CamOpts(val front: Boolean, val height: Int, val fps: Int, val mic: Boolean) {
    fun into(i: Intent): Intent =
        i.putExtra("front", front).putExtra("height", height).putExtra("fps", fps).putExtra("mic", mic)

    companion object {
        fun from(o: JSONObject) = CamOpts(
            front = o.optString("facing") == "Front",
            height = o.optInt("height", 720),
            fps = o.optInt("fps", 30).coerceIn(5, 60),
            mic = o.optBoolean("mic", true),
        )

        fun from(i: Intent) = CamOpts(
            front = i.getBooleanExtra("front", false),
            height = i.getIntExtra("height", 720),
            fps = i.getIntExtra("fps", 30),
            mic = i.getBooleanExtra("mic", true),
        )
    }
}

/** Camera requests from the PCs: ask, start, change or stop. */
object Cameras {
    const val DECLINED = "Not allowed on the phone."

    fun has(ctx: Context, permission: String) = ctx.checkSelfPermission(permission) == PackageManager.PERMISSION_GRANTED

    /** A `CameraWanted` event from the core (on the event thread). */
    fun wanted(ctx: Context, v: JSONObject) {
        val device = v.getString("device")
        val name = v.optString("name").ifEmpty { "your PC" }
        val o = v.optJSONObject("opts")
        if (o == null) {
            // The PC closed it (or went away), maybe before the user answered.
            Notes.cancel(ctx, Notes.cameraAskId(device))
            CameraActivity.dismissFor(device)
            CameraService.stopFor(device)
            return
        }
        val opts = CamOpts.from(o)
        val running = CameraService.current
        if (running != null && running.device == device) {
            running.update(opts) // front/back, quality, mic: no new question
            return
        }
        val ask = v.optBoolean("ask", true)
        if (ask || !has(ctx, Manifest.permission.CAMERA)) {
            askUser(ctx, device, name, opts, ask)
        } else {
            CameraService.start(ctx, device, name, opts)
        }
    }

    /** A dialog when the app is open, else a notification. */
    fun askUser(ctx: Context, device: String, name: String, opts: CamOpts, ask: Boolean) {
        if (MainActivity.visible) {
            try {
                ctx.startActivity(CameraActivity.intent(ctx, device, name, opts, ask, accepted = false))
                return
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "can't open the camera question: $e")
            }
        }
        Notes.cameraAsk(ctx, device, name, opts, ask)
    }

    /** Tells the PC the camera stopped, or won't start, and why. */
    fun stopped(ctx: Context, device: String, message: String?) {
        val req = JSONObject().put(
            "CameraStopped",
            JSONObject().put("device", device).put("message", message ?: JSONObject.NULL),
        )
        val app = ctx.applicationContext
        CoreHub.io.execute { CoreHub.request(app, req.toString()) }
    }
}

/**
 * Keeps the camera running for a PC, with the screen off too. A foreground
 * service of type camera (and microphone), with a "Stop" notification.
 */
class CameraService : Service() {
    companion object {
        private const val STOP = "app.intercourse.CAMERA_STOP"

        @Volatile var current: CameraService? = null
            private set

        fun start(ctx: Context, device: String, name: String, opts: CamOpts) {
            val i = opts.into(Intent(ctx, CameraService::class.java)).putExtra("device", device).putExtra("name", name)
            try {
                ctx.startForegroundService(i)
            } catch (e: Exception) {
                // Android doesn't let a background app start the camera: one tap is needed.
                Log.w(CoreHub.TAG, "camera from the background refused: $e")
                Notes.cameraAsk(ctx, device, name, opts, ask = false)
            }
        }

        /** The PC closed the camera. */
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
            ctx, 3, Intent(ctx, CameraService::class.java).setAction(STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        /** For the app: `{device, mic}` while a PC sees the camera, else null. */
        fun state(): Map<String, Any>? {
            val s = current ?: return null
            val d = s.device ?: return null
            return mapOf("device" to d, "mic" to s.micOn)
        }
    }

    private val main = Handler(Looper.getMainLooper())

    @Volatile var device: String? = null
        private set
    @Volatile private var micOn = false
    private var name = ""
    private var stream: CameraStream? = null
    private var generation = 0
    private var orientation: OrientationEventListener? = null
    @Volatile private var degrees = 0
    private var wake: PowerManager.WakeLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) {
            finish("Stopped on the phone.")
            return START_NOT_STICKY
        }
        val dev = intent?.getStringExtra("device")
        if (intent == null || dev == null) {
            // Restarted by Android after a crash: the PC asks again if it still wants it.
            leave()
            return START_NOT_STICKY
        }
        val name = intent.getStringExtra("name") ?: "your PC"
        val asked = CamOpts.from(intent)
        val opts = asked.copy(mic = asked.mic && Cameras.has(this, Manifest.permission.RECORD_AUDIO))
        if (!goForeground(name, opts.mic)) {
            Notes.cameraAsk(this, dev, name, asked, ask = false)
            if (stream == null) leave()
            return START_NOT_STICKY
        }
        val old = device
        if (old != null && old != dev) {
            stream?.stop()
            stream = null
            Cameras.stopped(this, old, "The phone's camera is now in use by $name.")
        }
        device = dev
        this.name = name
        current = this
        Notes.cancel(this, Notes.cameraAskId(dev))
        keepAwake()
        watchOrientation()
        restart(opts)
        return START_NOT_STICKY
    }

    /** New options from the PC while running. */
    fun update(asked: CamOpts) = main.post {
        if (device == null) return@post
        var mic = asked.mic && Cameras.has(this, Manifest.permission.RECORD_AUDIO)
        if (mic != micOn && !goForeground(name, mic)) mic = false
        restart(asked.copy(mic = mic))
    }

    private fun restart(opts: CamOpts) {
        val dev = device ?: return
        stream?.stop()
        micOn = opts.mic
        val gen = ++generation
        stream = CameraStream(applicationContext, dev, opts, { degrees }) { message ->
            main.post { if (gen == generation) finish(message) }
        }.also { it.start() }
    }

    /** Ends the camera. `message` tells the PC why (null: it asked). */
    private fun finish(message: String?) {
        val dev = device
        generation++
        stream?.stop()
        stream = null
        device = null
        micOn = false
        if (dev != null) Cameras.stopped(this, dev, message)
        leave()
    }

    private fun leave() {
        if (current === this) current = null
        orientation?.disable()
        orientation = null
        wake?.let { if (it.isHeld) it.release() }
        wake = null
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        if (device != null) finish("The camera stopped on the phone.")
        super.onDestroy()
    }

    private fun goForeground(name: String, mic: Boolean): Boolean {
        val n = Notes.cameraOn(this, name, mic)
        if (Build.VERSION.SDK_INT < 30) {
            startForeground(Notes.ID_CAMERA, n)
            return true
        }
        var type = ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA
        if (mic) type = type or ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
        return try {
            startForeground(Notes.ID_CAMERA, n, type)
            true
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "camera service can't go foreground: $e")
            if (stream == null) {
                // startForegroundService() must be answered by startForeground(), even to leave.
                try {
                    startForeground(Notes.ID_CAMERA, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE)
                } catch (_: Exception) {
                }
            }
            false
        }
    }

    private fun keepAwake() {
        if (wake?.isHeld == true) return
        wake = getSystemService(PowerManager::class.java)
            ?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "intercourse:camera")
            ?.apply {
                setReferenceCounted(false)
                acquire(4 * 60 * 60 * 1000L)
            }
    }

    /** How the phone is held, so the PC can show the picture upright. */
    private fun watchOrientation() {
        if (orientation != null) return
        orientation = object : OrientationEventListener(this) {
            override fun onOrientationChanged(o: Int) {
                if (o != ORIENTATION_UNKNOWN) degrees = o // flat on a table: keep the last
            }
        }.also { if (it.canDetectOrientation()) it.enable() }
    }
}

/** Camera -> hardware H.264 encoder -> core, on a thread of its own. */
class CameraStream(
    private val ctx: Context,
    private val device: String,
    private val opts: CamOpts,
    private val heldAt: () -> Int,
    private val onEnd: (String?) -> Unit,
) {
    private val thread = HandlerThread("ic-camera").apply { start() }
    private val handler = Handler(thread.looper)
    private val ended = AtomicBoolean(false)
    private var camera: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var codec: MediaCodec? = null
    private var input: Surface? = null
    private var sensor = 90
    private var front = false
    private var fpsRanges: Array<Range<Int>>? = null
    private var lastKeyAsk = 0L

    fun start() {
        handler.post {
            try {
                open()
            } catch (e: Exception) {
                Log.w(CoreHub.TAG, "camera: $e")
                end(problem(e))
            }
        }
    }

    /** Stops without telling anyone (the service does). */
    fun stop() {
        ended.set(true)
        handler.post { release() }
        thread.quitSafely()
    }

    /** Stopped by itself (an error): tells the service once. */
    private fun end(message: String) {
        if (!ended.compareAndSet(false, true)) return
        handler.post { release() }
        thread.quitSafely()
        onEnd(message)
    }

    @SuppressLint("MissingPermission") // checked before the service starts
    private fun open() {
        val cm = ctx.getSystemService(CameraManager::class.java)
        val id = pickCamera(cm) ?: return end("The phone has no camera.")
        val ch = cm.getCameraCharacteristics(id)
        sensor = ch.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 90
        front = ch.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT
        fpsRanges = ch.get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
        val map = ch.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            ?: return end("The phone's camera didn't say what it can do.")
        val sizes = map.getOutputSizes(MediaCodec::class.java)?.toList().orEmpty()
        val (c, size) = makeEncoder(sizes) ?: return end("The phone can't encode video at ${opts.height}p.")
        codec = c
        input = c.createInputSurface()
        c.start()
        // The PC learns the size first; frames before that are dropped.
        val started = JSONObject().put(
            "CameraStarted",
            JSONObject().put("device", device).put("width", size.width).put("height", size.height).put("mic", opts.mic),
        )
        CoreHub.errorOf(CoreHub.request(ctx, started.toString()))?.let { return end(it) }
        if (ended.get()) return
        Log.i(CoreHub.TAG, "camera $id (${if (front) "front" else "back"}) at ${size.width}x${size.height}")
        cm.openCamera(id, cameraState, handler)
    }

    private fun pickCamera(cm: CameraManager): String? {
        val want = if (opts.front) CameraCharacteristics.LENS_FACING_FRONT else CameraCharacteristics.LENS_FACING_BACK
        val ids = cm.cameraIdList
        return ids.firstOrNull { cm.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == want }
            ?: ids.firstOrNull()
    }

    /** Sizes to try, best first: about 16:9 at the asked height, then smaller ones. */
    private fun candidates(sizes: List<Size>): List<Size> {
        val fit = sizes.filter { it.width >= it.height && it.height in 240..opts.height }
        if (fit.isEmpty()) return sizes.sortedBy { abs(it.height - opts.height) }
        return fit.sortedWith(
            compareBy<Size>({ abs(it.width * 9 - it.height * 16) > it.height }, { -it.height }, { -it.width }),
        )
    }

    private fun format(s: Size, baseline: Boolean) =
        MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, s.width, s.height).apply {
            setInteger(MediaFormat.KEY_COLOR_FORMAT, MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface)
            setInteger(MediaFormat.KEY_BIT_RATE, (s.width.toLong() * s.height * opts.fps / 10).toInt().coerceIn(500_000, 8_000_000))
            setInteger(MediaFormat.KEY_FRAME_RATE, opts.fps)
            setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 2)
            // Baseline: no B-frames (lower delay), and every decoder takes it.
            if (baseline) setInteger(MediaFormat.KEY_PROFILE, MediaCodecInfo.CodecProfileLevel.AVCProfileBaseline)
        }

    /** A configured hardware encoder for the best size it takes. */
    private fun makeEncoder(sizes: List<Size>): Pair<MediaCodec, Size>? {
        val list = MediaCodecList(MediaCodecList.REGULAR_CODECS)
        for (s in candidates(sizes).take(6)) {
            val name = list.findEncoderForFormat(format(s, baseline = false)) ?: continue
            val c = try {
                MediaCodec.createByCodecName(name)
            } catch (e: Exception) {
                continue
            }
            for (baseline in listOf(true, false)) {
                try {
                    c.setCallback(encoded, handler)
                    c.configure(format(s, baseline), null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                    return c to s
                } catch (e: Exception) {
                    Log.w(CoreHub.TAG, "encoder $name at ${s.width}x${s.height}: $e")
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

    private val cameraState = object : CameraDevice.StateCallback() {
        override fun onOpened(cam: CameraDevice) {
            if (ended.get()) return cam.close()
            camera = cam
            try {
                startSession(cam)
            } catch (e: Exception) {
                end(problem(e))
            }
        }

        override fun onDisconnected(cam: CameraDevice) {
            cam.close()
            camera = null
            end("Another app took the phone's camera.")
        }

        override fun onError(cam: CameraDevice, error: Int) {
            cam.close()
            camera = null
            end(
                when (error) {
                    ERROR_CAMERA_IN_USE, ERROR_MAX_CAMERAS_IN_USE -> "The phone's camera is in use by another app."
                    ERROR_CAMERA_DISABLED -> "The phone's camera is turned off by a policy."
                    else -> "The phone's camera failed (error $error)."
                },
            )
        }
    }

    @Suppress("DEPRECATION") // the session API that works back to Android 8
    private fun startSession(cam: CameraDevice) {
        val surface = input ?: return
        cam.createCaptureSession(
            listOf(surface),
            object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(s: CameraCaptureSession) {
                    if (ended.get()) return s.close()
                    session = s
                    try {
                        val req = cam.createCaptureRequest(CameraDevice.TEMPLATE_RECORD)
                        req.addTarget(surface)
                        fpsRange()?.let { req.set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, it) }
                        s.setRepeatingRequest(req.build(), null, handler)
                    } catch (e: Exception) {
                        end(problem(e))
                    }
                }

                override fun onConfigureFailed(s: CameraCaptureSession) {
                    end("The phone's camera couldn't start at ${opts.height}p.")
                }
            },
            handler,
        )
    }

    /** Up to the asked frame rate; a range that may slow down in the dark looks better than black. */
    private fun fpsRange(): Range<Int>? {
        val all = fpsRanges ?: return null
        return all.filter { it.upper == opts.fps }.minByOrNull { abs(it.lower - 15) }
            ?: all.filter { it.upper <= opts.fps }.maxByOrNull { it.upper }
    }

    private val encoded = object : MediaCodec.Callback() {
        override fun onInputBufferAvailable(c: MediaCodec, index: Int) {} // fed by the camera's surface

        override fun onOutputBufferAvailable(c: MediaCodec, index: Int, info: MediaCodec.BufferInfo) {
            if (ended.get()) return
            try {
                val buf = c.getOutputBuffer(index)
                if (buf != null && info.size > 0 &&
                    Native.videoFrame(buf, info.offset, info.size, info.presentationTimeUs, info.flags, rotation())
                ) {
                    askKeyframe(c)
                }
                c.releaseOutputBuffer(index, false)
            } catch (e: IllegalStateException) {
                // released meanwhile
            }
        }

        override fun onError(c: MediaCodec, e: MediaCodec.CodecException) {
            Log.w(CoreHub.TAG, "encoder: $e")
            end("The phone's video encoder failed.")
        }

        override fun onOutputFormatChanged(c: MediaCodec, format: MediaFormat) {}
    }

    /** Degrees clockwise the PC turns the picture to show it upright. */
    private fun rotation(): Int {
        val held = (heldAt() + 45) / 90 * 90 % 360
        return if (front) (sensor - held + 360) % 360 else (sensor + held) % 360
    }

    /** The PC lost frames or a viewer joined: a keyframe lets it pick up. */
    private fun askKeyframe(c: MediaCodec) {
        val now = SystemClock.elapsedRealtime()
        if (now - lastKeyAsk < 300) return
        lastKeyAsk = now
        c.setParameters(Bundle().apply { putInt(MediaCodec.PARAMETER_KEY_REQUEST_SYNC_FRAME, 0) })
    }

    private fun release() {
        try {
            session?.close()
        } catch (_: Exception) {
        }
        session = null
        try {
            camera?.close()
        } catch (_: Exception) {
        }
        camera = null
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

    private fun problem(e: Exception) = when (e) {
        is SecurityException -> "Intercourse isn't allowed to use the phone's camera."
        is CameraAccessException -> "The phone's camera is busy or turned off."
        else -> "The phone's camera couldn't start: ${e.message ?: e.javaClass.simpleName}"
    }
}

/**
 * "Let Desktop use your camera?", then Android's own permission questions,
 * then starts [CameraService]. It runs in front, which Android needs for a
 * camera to start.
 */
class CameraActivity : Activity() {
    companion object {
        private var showing: WeakReference<CameraActivity>? = null

        fun intent(ctx: Context, device: String, name: String, opts: CamOpts, ask: Boolean, accepted: Boolean): Intent =
            opts.into(Intent(ctx, CameraActivity::class.java))
                .putExtra("device", device)
                .putExtra("name", name)
                .putExtra("ask", ask)
                .putExtra("accepted", accepted)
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
    private var opts = CamOpts(front = false, height = 720, fps = 30, mic = true)
    private var answered = false
    private var dialog: AlertDialog? = null
    private val main = Handler(Looper.getMainLooper())

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        showing = WeakReference(this)
        device = intent.getStringExtra("device") ?: return finish()
        name = intent.getStringExtra("name") ?: "your PC"
        opts = CamOpts.from(intent)
        Notes.cancel(this, Notes.cameraAskId(device))
        CoreService.start(this)
        if (intent.getBooleanExtra("accepted", false) || !intent.getBooleanExtra("ask", true)) permissions() else confirm()
    }

    private fun confirm() {
        val night = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        val theme = if (night) android.R.style.Theme_DeviceDefault_Dialog_Alert else android.R.style.Theme_DeviceDefault_Light_Dialog_Alert
        val what = if (opts.mic) "camera and mic" else "camera"
        val sees = if (opts.mic) "sees and hears" else "sees"
        dialog = AlertDialog.Builder(this, theme)
            .setTitle("Let $name use your $what?")
            .setMessage("$name $sees what this phone does until you stop it here or close it there.")
            .setPositiveButton("Allow") { _, _ -> permissions() }
            .setNegativeButton("Don't Allow") { _, _ -> decline(Cameras.DECLINED) }
            .setOnCancelListener { decline(Cameras.DECLINED) }
            .show()
    }

    private fun permissions() {
        val need = ArrayList<String>()
        if (!Cameras.has(this, Manifest.permission.CAMERA)) need += Manifest.permission.CAMERA
        if (opts.mic && !Cameras.has(this, Manifest.permission.RECORD_AUDIO)) need += Manifest.permission.RECORD_AUDIO
        if (need.isEmpty()) start() else requestPermissions(need.toTypedArray(), 7)
    }

    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != 7) return
        if (Cameras.has(this, Manifest.permission.CAMERA)) {
            start()
        } else {
            decline("The phone doesn't let Intercourse use its camera. Allow it in the phone's settings.")
        }
    }

    /** Starts the service while this is in front, and stays a moment so Android counts it. */
    private fun start() {
        answered = true
        CameraService.start(this, device, name, opts)
        val until = SystemClock.elapsedRealtime() + 3000
        fun check() {
            if (CameraService.current?.device == device || SystemClock.elapsedRealtime() > until) finish()
            else main.postDelayed({ check() }, 100)
        }
        check()
    }

    private fun decline(message: String) {
        if (answered) return
        answered = true
        Cameras.stopped(this, device, message)
        finish()
    }

    override fun onDestroy() {
        dialog?.dismiss()
        if (isFinishing && !answered && device.isNotEmpty()) Cameras.stopped(this, device, Cameras.DECLINED)
        if (showing?.get() === this) showing = null
        super.onDestroy()
    }
}
