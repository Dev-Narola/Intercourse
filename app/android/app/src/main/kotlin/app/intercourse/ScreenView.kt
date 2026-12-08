package app.intercourse

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.SurfaceTexture
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.util.TypedValue
import android.view.GestureDetector
import android.view.Gravity
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.Surface
import android.view.TextureView
import android.view.View
import android.view.WindowInsets
import android.view.WindowInsetsController
import android.view.WindowManager
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import org.json.JSONObject
import java.nio.ByteBuffer
import kotlin.concurrent.thread
import kotlin.math.max
import kotlin.math.min

/**
 * A PC's screen on this phone (PRD F7), full screen. Pinch to zoom, drag to
 * look around, double-tap to zoom in or back out, tap for the controls.
 *
 * Frames come from the core (Native.nextVideo) and go into a hardware H.264
 * decoder that draws straight onto a TextureView, whose matrix does the
 * fitting and zooming. Leaving the screen closes it, and the PC stops sharing.
 */
class ScreenViewActivity : Activity() {
    companion object {
        fun intent(ctx: Context, device: String, name: String): Intent =
            Intent(ctx, ScreenViewActivity::class.java).putExtra("device", device).putExtra("name", name)

        private const val FPS = 30
        private const val MAX_ZOOM = 6f
    }

    private val main = Handler(Looper.getMainLooper())
    private lateinit var tex: TextureView
    private lateinit var bar: LinearLayout
    private lateinit var quality: TextView
    private lateinit var message: TextView

    private var device = ""
    private var name = ""
    @Volatile private var surface: Surface? = null
    @Volatile private var running = true
    @Volatile private var watchId = -1L
    private var lines = 1080

    // The picture and how it's shown (main thread only).
    private var picW = 0
    private var picH = 0
    private var zoom = 1f
    private var panX = 0f
    private var panY = 0f
    private var live = false
    private val hideBar = Runnable { showBar(false) }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        device = intent.getStringExtra("device") ?: return finish()
        name = intent.getStringExtra("name") ?: "the PC"
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        setContentView(build())
        immersive()
        say("Asking $name…")
        thread(name = "ic-view", isDaemon = true) { pump() }
    }

    override fun onStop() {
        super.onStop()
        // Watching a screen nobody looks at only costs the PC and the network.
        if (!isChangingConfigurations) finish()
    }

    override fun onDestroy() {
        running = false
        main.removeCallbacksAndMessages(null)
        val id = watchId
        if (id >= 0) CoreHub.io.execute { Native.unwatchVideo(id) }
        super.onDestroy()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) immersive()
    }

    // ----- frames -------------------------------------------------------------

    /** Reads the core's feed and decodes it, on its own thread. */
    private fun pump() {
        val opts = optsJson()
        val reply = try {
            CoreHub.ensureStarted(this)?.let { JSONObject().put("Error", it).toString() } ?: Native.watchScreen(device, opts)
        } catch (e: Throwable) {
            JSONObject().put("Error", e.message ?: "Intercourse isn't running").toString()
        }
        CoreHub.errorOf(reply)?.let { return say(it) }
        val id = JSONObject(reply).getLong("id")
        watchId = id
        if (!running) return Native.unwatchVideo(id)

        var decoder: MediaCodec? = null
        var width = 0
        var height = 0
        var needKey = true
        val info = MediaCodec.BufferInfo()
        try {
            while (running) {
                val b = Native.nextVideo(id, 200)
                if (b == null) {
                    decoder?.let { drain(it, info) }
                    continue
                }
                if (b[0].toInt() == 1) {
                    val j = String(b, 1, b.size - 1, Charsets.UTF_8)
                    when {
                        j == "\"Waiting\"" -> say("Waiting for $name to share its screen…")
                        j.startsWith("{\"Started\"") -> {
                            val s = JSONObject(j).getJSONObject("Started")
                            width = s.getInt("width")
                            height = s.getInt("height")
                            decoder = release(decoder) // a new size: a new decoder
                            needKey = true
                            val (w, h) = width to height
                            main.post { picture(w, h) }
                        }
                        j.startsWith("{\"Stopped\"") -> {
                            decoder = release(decoder)
                            needKey = true
                            val why = JSONObject(j).getJSONObject("Stopped").optString("message")
                            say(why.ifEmpty { "$name stopped sharing." })
                            main.post { live = false }
                            break // over: the message stays until Done
                        }
                    }
                    continue
                }
                val key = b[1].toInt() != 0
                if (needKey && !key) continue // can't decode from the middle
                if (width == 0) continue
                var d = decoder
                if (d == null) {
                    val s = surface ?: continue
                    d = makeDecoder(width, height, s) ?: return say("This phone can't show the picture.")
                    decoder = d
                }
                val i = d.dequeueInputBuffer(50_000)
                if (i < 0) {
                    needKey = true // the decoder fell behind: pick up at the next keyframe
                    drain(d, info)
                    continue
                }
                val input = d.getInputBuffer(i) ?: continue
                val size = b.size - 12
                input.clear()
                input.put(b, 12, size)
                val pts = ByteBuffer.wrap(b, 2, 8).long
                d.queueInputBuffer(i, 0, size, pts, if (key) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0)
                needKey = false
                drain(d, info)
                if (key) main.post { if (!live) shown() }
            }
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "screen viewer: $e")
            if (running) say("The picture stopped. Close and try again.")
        } finally {
            release(decoder)
        }
    }

    private fun optsJson() = JSONObject().put("monitor", 0).put("max_height", lines).put("fps", FPS).toString()

    private fun makeDecoder(w: Int, h: Int, s: Surface): MediaCodec? = try {
        val f = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, w, h)
        if (Build.VERSION.SDK_INT >= 30) f.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC).apply {
            configure(f, s, null, 0)
            start()
        }
    } catch (e: Exception) {
        Log.w(CoreHub.TAG, "decoder at ${w}x$h: $e")
        null
    }

    /** Shows every decoded picture right away: lowest delay. */
    private fun drain(d: MediaCodec, info: MediaCodec.BufferInfo) {
        while (true) {
            val o = d.dequeueOutputBuffer(info, 0)
            when {
                o >= 0 -> d.releaseOutputBuffer(o, true)
                o == MediaCodec.INFO_TRY_AGAIN_LATER -> return
                // format or buffers changed: just go on
            }
        }
    }

    private fun release(d: MediaCodec?): MediaCodec? {
        try {
            d?.stop()
        } catch (_: Exception) {
        }
        try {
            d?.release()
        } catch (_: Exception) {
        }
        return null
    }

    // ----- what's shown -------------------------------------------------------

    private fun dp(v: Float) = TypedValue.applyDimension(TypedValue.COMPLEX_UNIT_DIP, v, resources.displayMetrics)

    private fun pill(color: Int, radius: Float) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(radius)
    }

    private fun label(text: String, sp: Float, bold: Boolean, color: Int) = TextView(this).apply {
        this.text = text
        setTextColor(color)
        setTextSize(TypedValue.COMPLEX_UNIT_SP, sp)
        typeface = Typeface.create("sans-serif", if (bold) Typeface.BOLD else Typeface.NORMAL)
        letterSpacing = -0.01f
        isSingleLine = true
    }

    private fun build(): View {
        val root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }

        tex = TextureView(this).apply {
            surfaceTextureListener = object : TextureView.SurfaceTextureListener {
                override fun onSurfaceTextureAvailable(st: SurfaceTexture, w: Int, h: Int) {
                    surface = Surface(st)
                    applyTransform()
                }

                override fun onSurfaceTextureSizeChanged(st: SurfaceTexture, w: Int, h: Int) = applyTransform()

                override fun onSurfaceTextureDestroyed(st: SurfaceTexture): Boolean {
                    surface?.release()
                    surface = null
                    return true
                }

                override fun onSurfaceTextureUpdated(st: SurfaceTexture) {}
            }
            addOnLayoutChangeListener { _, _, _, _, _, _, _, _, _ -> applyTransform() }
        }
        root.addView(tex, FrameLayout.LayoutParams(FrameLayout.LayoutParams.MATCH_PARENT, FrameLayout.LayoutParams.MATCH_PARENT))

        val scaler = ScaleGestureDetector(this, object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
            override fun onScale(d: ScaleGestureDetector): Boolean {
                zoomBy(d.scaleFactor, d.focusX, d.focusY)
                return true
            }
        })
        val gestures = GestureDetector(this, object : GestureDetector.SimpleOnGestureListener() {
            override fun onSingleTapConfirmed(e: MotionEvent): Boolean {
                showBar(bar.alpha < 0.5f)
                return true
            }

            override fun onDoubleTap(e: MotionEvent): Boolean {
                if (zoom > 1.01f) {
                    zoom = 1f
                    panX = 0f
                    panY = 0f
                    applyTransform()
                } else {
                    zoomBy(2.5f, e.x, e.y)
                }
                return true
            }

            override fun onScroll(e1: MotionEvent?, e2: MotionEvent, dx: Float, dy: Float): Boolean {
                if (zoom <= 1f) return false
                panX -= dx
                panY -= dy
                applyTransform()
                return true
            }
        })
        tex.setOnTouchListener { _, ev ->
            scaler.onTouchEvent(ev)
            if (!scaler.isInProgress) gestures.onTouchEvent(ev)
            true
        }

        // The message in the middle: "Waiting for Desktop…", "Sharing stopped."
        message = label("", 16f, false, Color.WHITE).apply {
            isSingleLine = false
            gravity = Gravity.CENTER
            maxWidth = dp(300f).toInt()
            setPadding(dp(18f).toInt(), dp(12f).toInt(), dp(18f).toInt(), dp(12f).toInt())
            background = pill(0xB31C1C1E.toInt(), 16f)
        }
        root.addView(message, FrameLayout.LayoutParams(FrameLayout.LayoutParams.WRAP_CONTENT, FrameLayout.LayoutParams.WRAP_CONTENT, Gravity.CENTER))

        // A floating bar, like iOS's video player: Done, the name, quality.
        bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = pill(0xCC1C1C1E.toInt(), 22f)
            setPadding(dp(6f).toInt(), 0, dp(6f).toInt(), 0)
            elevation = dp(6f)
        }
        val done = label("Done", 17f, true, 0xFF0A84FF.toInt()).apply {
            setPadding(dp(12f).toInt(), dp(10f).toInt(), dp(12f).toInt(), dp(10f).toInt())
            setOnClickListener { finish() }
        }
        val title = label(name, 15f, true, Color.WHITE).apply {
            gravity = Gravity.CENTER
            setPadding(dp(8f).toInt(), 0, dp(8f).toInt(), 0)
        }
        quality = label("HD", 13f, true, Color.WHITE).apply {
            gravity = Gravity.CENTER
            background = pill(0x33FFFFFF, 8f)
            setPadding(dp(9f).toInt(), dp(4f).toInt(), dp(9f).toInt(), dp(4f).toInt())
            setOnClickListener { switchQuality() }
        }
        bar.addView(done, LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, dp(44f).toInt()))
        bar.addView(title, LinearLayout.LayoutParams(0, LinearLayout.LayoutParams.WRAP_CONTENT, 1f))
        bar.addView(quality, LinearLayout.LayoutParams(LinearLayout.LayoutParams.WRAP_CONTENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply {
            marginEnd = dp(8f).toInt()
        })
        val barParams = FrameLayout.LayoutParams(
            min(dp(420f).toInt(), resources.displayMetrics.widthPixels - dp(24f).toInt()),
            dp(44f).toInt(),
            Gravity.TOP or Gravity.CENTER_HORIZONTAL,
        ).apply { topMargin = dp(12f).toInt() }
        root.addView(bar, barParams)
        root.setOnApplyWindowInsetsListener { _, insets ->
            // Keep the bar clear of a camera cutout.
            @Suppress("DEPRECATION")
            val top = if (Build.VERSION.SDK_INT >= 28) insets.displayCutout?.safeInsetTop ?: 0 else 0
            (bar.layoutParams as FrameLayout.LayoutParams).topMargin = top + dp(12f).toInt()
            bar.requestLayout()
            insets
        }
        return root
    }

    private fun immersive() {
        if (Build.VERSION.SDK_INT >= 28) {
            window.attributes = window.attributes.apply {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
        }
        if (Build.VERSION.SDK_INT >= 30) {
            window.setDecorFitsSystemWindows(false)
            window.insetsController?.let {
                it.hide(WindowInsets.Type.systemBars())
                it.systemBarsBehavior = WindowInsetsController.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            }
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_IMMERSIVE_STICKY or
                View.SYSTEM_UI_FLAG_FULLSCREEN or
                View.SYSTEM_UI_FLAG_HIDE_NAVIGATION or
                View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
                View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        }
    }

    /** A message in the middle (null hides it); from any thread. */
    private fun say(text: String?) {
        main.post {
            message.text = text.orEmpty()
            message.visibility = if (text == null) View.GONE else View.VISIBLE
            if (text != null) showBar(true, stay = true)
        }
    }

    /** The first picture is on screen. */
    private fun shown() {
        live = true
        say(null)
        showBar(true)
    }

    private fun showBar(show: Boolean, stay: Boolean = false) {
        main.removeCallbacks(hideBar)
        bar.animate().alpha(if (show) 1f else 0f).setDuration(220).withEndAction {
            bar.visibility = if (bar.alpha < 0.5f) View.INVISIBLE else View.VISIBLE
        }.start()
        if (show) bar.visibility = View.VISIBLE
        if (show && !stay && live) main.postDelayed(hideBar, 3000)
    }

    private fun switchQuality() {
        lines = if (lines == 1080) 720 else 1080
        quality.text = if (lines == 1080) "HD" else "SD"
        showBar(true)
        val id = watchId
        if (id < 0) return
        val opts = optsJson()
        CoreHub.io.execute {
            Native.videoOptions(id, opts)?.let { Log.w(CoreHub.TAG, "quality: $it") }
        }
    }

    // ----- fitting and zooming ------------------------------------------------

    private fun picture(w: Int, h: Int) {
        picW = w
        picH = h
        zoom = 1f
        panX = 0f
        panY = 0f
        applyTransform()
    }

    /** Zooms by `f` keeping the point under (fx, fy) where it is. */
    private fun zoomBy(f: Float, fx: Float, fy: Float) {
        val next = (zoom * f).coerceIn(1f, MAX_ZOOM)
        val k = next / zoom
        val cx = tex.width / 2f + panX
        val cy = tex.height / 2f + panY
        panX = fx - (fx - cx) * k - tex.width / 2f
        panY = fy - (fy - cy) * k - tex.height / 2f
        zoom = next
        applyTransform()
    }

    /** The picture fitted to the view (whole, keeping its shape), then zoomed and moved. */
    private fun applyTransform() {
        val vw = tex.width.toFloat()
        val vh = tex.height.toFloat()
        if (vw <= 0f || vh <= 0f || picW == 0 || picH == 0) return
        val fit = min(vw / picW, vh / picH)
        val w = picW * fit * zoom
        val h = picH * fit * zoom
        // Never past the picture's edges.
        val maxX = max(0f, (w - vw) / 2f)
        val maxY = max(0f, (h - vh) / 2f)
        panX = panX.coerceIn(-maxX, maxX)
        panY = panY.coerceIn(-maxY, maxY)
        val m = Matrix()
        m.setScale(w / vw, h / vh)
        m.postTranslate((vw - w) / 2f + panX, (vh - h) / 2f + panY)
        tex.setTransform(m)
    }
}
