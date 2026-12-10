package app.intercourse

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.graphics.BlurMaskFilter
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.DisplayMetrics
import android.util.Log
import android.view.Display
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.ViewConfiguration
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityNodeInfo
import org.json.JSONObject
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.abs
import kotlin.math.hypot
import kotlin.math.max
import kotlin.math.roundToInt

/**
 * A PC's mouse and keyboard on this phone. While a PC's cursor is on this
 * screen the core sends `{"input": ...}` events; [ControlService], an
 * accessibility service the user turns on, shows the pointer and turns clicks
 * into taps, drags into swipes, the wheel into scrolling and keys into typing.
 */
object Control {
    /** The running service, while the user has it turned on. */
    @Volatile var service: ControlService? = null

    /** The app (set when the core starts), for switching the service. */
    @Volatile var app: Context? = null

    private var lastScreen: String? = null

    /*
     * Payment apps (Google Pay and others) refuse to work while an
     * accessibility service like this one is on: remote control is how phone
     * scams work. So the service is on only while it's needed.
     *
     * Automatic: once Intercourse may switch it itself (WRITE_SECURE_SETTINGS,
     * granted once over USB with `adb shell pm grant app.intercourse
     * android.permission.WRITE_SECURE_SETTINGS`), it turns on when a PC's
     * cursor comes over and off a little after it leaves.
     *
     * Either way, a payment app coming to the front turns it off at once, and
     * PCs can't bring it back for a few minutes.
     */
    private val main = Handler(Looper.getMainLooper())
    private const val OFF_AFTER_MS = 20_000L
    private const val PAUSE_MS = 3 * 60_000L
    private const val SECURE_SETTINGS = "android.permission.WRITE_SECURE_SETTINGS"

    /** Payment apps that refuse to work while the service is on. */
    val PAYMENT_APPS = setOf(
        "com.google.android.apps.nbu.paisa.user", // Google Pay (India)
        "com.google.android.apps.walletnfcrel", // Google Wallet
        "com.phonepe.app",
        "net.one97.paytm",
        "in.org.npci.upiapp", // BHIM
        "com.dreamplug.androidapp", // CRED
        "com.mobikwik_new",
        "com.sbi.lotusintouch", // YONO SBI
        "com.csam.icici.bank.imobile",
        "com.snapwork.hdfc",
        "com.axis.mobile",
        "com.msf.kbank.mobile", // Kotak
    )

    /** A PC's cursor is on this phone (between its Enter and Leave). */
    @Volatile private var inside = false

    /** Where a PC's cursor came in while the service was still starting. */
    @Volatile private var pending: Pair<Int, Int>? = null

    /** A payment app was opened: PCs can't switch the service on until then. */
    @Volatile private var pausedUntil = 0L

    private val autoOff = Runnable {
        val ctx = app
        if (!inside && ctx != null && canSwitch(ctx)) {
            Log.i(CoreHub.TAG, "control: no PC cursor here for a while, turning off")
            service?.disableSelf()
        }
    }

    /** Whether Intercourse may switch its service on and off itself. */
    fun canSwitch(ctx: Context): Boolean =
        ctx.checkSelfPermission(SECURE_SETTINGS) == android.content.pm.PackageManager.PERMISSION_GRANTED

    private fun paused() = SystemClock.elapsedRealtime() < pausedUntil

    /** Tells the core whether PCs can come in, or why not ("" = the service is off). */
    fun reportReady() {
        val ctx = app
        val why = when {
            paused() -> "A payment app is open on the phone, so its mouse control is off for a few minutes."
            service != null -> null
            ctx != null && canSwitch(ctx) -> null // switched on when a cursor comes
            else -> ""
        }
        CoreHub.io.execute {
            if (!CoreHub.running) return@execute
            try {
                Native.setControlReady(why)
            } catch (e: Throwable) {
                Log.w(CoreHub.TAG, "control: $e")
            }
        }
    }

    /** The service connected: catch up with a cursor that came while it started. */
    fun connected(s: ControlService) {
        service = s
        reportReady()
        val at = pending
        pending = null
        if (at != null && inside) {
            s.enter(at.first, at.second)
        } else if (!inside) {
            main.removeCallbacks(autoOff)
            main.postDelayed(autoOff, OFF_AFTER_MS)
        }
    }

    /** A payment app came to the front: the service turns off, and stays off a while. */
    fun paymentAppOpened(s: ControlService, pkg: String) {
        Log.i(CoreHub.TAG, "control: $pkg opened, turning off")
        pausedUntil = SystemClock.elapsedRealtime() + PAUSE_MS
        main.postDelayed({ reportReady() }, PAUSE_MS + 500)
        val auto = canSwitch(s)
        s.disableSelf()
        if (!auto) Notes.controlPaused(s)
    }

    /** Turns the service on (automatic mode only). */
    private fun switchOn() {
        val ctx = app ?: return
        if (paused() || !canSwitch(ctx)) return
        main.removeCallbacks(autoOff)
        try {
            val cr = ctx.contentResolver
            val me = ComponentName(ctx, ControlService::class.java)
            val others = (Settings.Secure.getString(cr, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES) ?: "")
                .split(':')
                .filter { it.isNotBlank() && ComponentName.unflattenFromString(it) != me }
            Settings.Secure.putString(
                cr, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES, (others + me.flattenToString()).joinToString(":"),
            )
            Settings.Secure.putInt(cr, Settings.Secure.ACCESSIBILITY_ENABLED, 1)
            Log.i(CoreHub.TAG, "control: a PC's cursor came, turning on")
        } catch (e: SecurityException) {
            Log.w(CoreHub.TAG, "control: can't switch on: $e")
        }
    }

    /** Tells the PCs this phone's screen: they move the pointer in its pixels. */
    fun reportScreen(ctx: Context, force: Boolean = false) {
        val display = ctx.getSystemService(DisplayManager::class.java)?.getDisplay(Display.DEFAULT_DISPLAY) ?: return
        val dm = DisplayMetrics()
        @Suppress("DEPRECATION")
        display.getRealMetrics(dm)
        if (dm.widthPixels <= 0 || dm.heightPixels <= 0) return
        val screen = JSONObject()
            .put("width", dm.widthPixels)
            .put("height", dm.heightPixels)
            .put("scale_pct", (dm.density * 100).roundToInt().coerceIn(50, 1000))
        val json = JSONObject().put("SetScreen", JSONObject().put("screen", screen)).toString()
        synchronized(this) {
            if (json == lastScreen && !force) return
            lastScreen = json
        }
        CoreHub.io.execute {
            if (CoreHub.running) CoreHub.errorOf(Native.request(json))?.let { Log.w(CoreHub.TAG, "screen: $it") }
        }
    }

    /** One `{"input": ...}` event from the core (on the event thread). */
    fun onInput(v: Any) {
        if (v is String) {
            if (v == "Leave") {
                inside = false
                pending = null
                service?.leave()
                main.removeCallbacks(autoOff)
                main.postDelayed(autoOff, OFF_AFTER_MS)
            }
            return
        }
        val o = v as? JSONObject ?: return
        val kind = o.keys().asSequence().firstOrNull() ?: return
        val e = o.optJSONObject(kind) ?: return
        if (kind == "Enter") {
            inside = true
            main.removeCallbacks(autoOff)
        }
        val s = service
        if (s == null) {
            // Still starting (or off): remember where the cursor is.
            if (kind == "Enter" || kind == "Move") pending = e.getInt("x") to e.getInt("y")
            if (kind == "Enter") main.post { switchOn() }
            return
        }
        when (kind) {
            "Enter" -> s.enter(e.getInt("x"), e.getInt("y"))
            "Move" -> s.moveTo(e.getInt("x"), e.getInt("y"))
            "Button" -> s.button(e.getString("button"), e.getBoolean("down"))
            "Wheel" -> s.wheel(e.getInt("dx"), e.getInt("dy"))
            "Key" -> s.key(e.getInt("key"), e.getBoolean("down"), if (e.isNull("text")) null else e.getString("text"))
        }
    }

    /** Whether the user turned the service on (it may not have connected yet). */
    fun enabled(ctx: Context): Boolean {
        if (service != null) return true
        val list = Settings.Secure.getString(ctx.contentResolver, Settings.Secure.ENABLED_ACCESSIBILITY_SERVICES) ?: return false
        val me = ComponentName(ctx, ControlService::class.java)
        return list.split(':').any { ComponentName.unflattenFromString(it) == me }
    }
}

/** Shows a PC's pointer on this phone and acts for its mouse and keyboard. */
class ControlService : AccessibilityService() {
    private val main = Handler(Looper.getMainLooper())
    private val wm by lazy { getSystemService(WindowManager::class.java) }

    // The PC's pointer, in screen pixels: written by the event thread.
    @Volatile private var px = 0
    @Volatile private var py = 0
    private val placing = AtomicBoolean(false)

    // The rest is used on the main thread only.
    private var cursor: CursorView? = null
    private var lp: WindowManager.LayoutParams? = null
    private var press: Press? = null
    private var mods = 0
    private var wheelX = 0
    private var wheelY = 0
    private var wheelPending = false
    private val flushWheel = Runnable { scroll() }

    /** The left button held down: where it went since. */
    private class Press(val x: Int, val y: Int, val at: Long, private val slop: Float) {
        val path = Path().apply { moveTo(x.toFloat(), y.toFloat()) }
        var far = false

        fun to(nx: Int, ny: Int) {
            if (!far && hypot((nx - x).toFloat(), (ny - y).toFloat()) > slop) far = true
            path.lineTo(nx.toFloat(), ny.toFloat())
        }
    }

    override fun onServiceConnected() {
        super.onServiceConnected()
        if (Control.app == null) Control.app = applicationContext
        Control.connected(this)
        Control.reportScreen(this)
    }

    override fun onUnbind(intent: Intent?): Boolean {
        gone()
        return super.onUnbind(intent)
    }

    override fun onDestroy() {
        gone()
        super.onDestroy()
    }

    private fun gone() {
        if (Control.service === this) {
            Control.service = null
            Control.reportReady()
        }
        press = null
        removeCursor()
    }

    /** Only window changes come here: a payment app in front turns the service off. */
    override fun onAccessibilityEvent(event: AccessibilityEvent?) {
        if (event?.eventType != AccessibilityEvent.TYPE_WINDOW_STATE_CHANGED) return
        val pkg = event.packageName?.toString() ?: return
        if (pkg in Control.PAYMENT_APPS) Control.paymentAppOpened(this, pkg)
    }

    override fun onInterrupt() {}

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        Control.reportScreen(this)
    }

    // ----- from the event thread -------------------------------------------

    fun enter(x: Int, y: Int) {
        px = x
        py = y
        main.post {
            showCursor()
            place()
        }
    }

    /** Moves come fast: only the latest is drawn. */
    fun moveTo(x: Int, y: Int) {
        px = x
        py = y
        if (placing.compareAndSet(false, true)) {
            main.post {
                placing.set(false)
                place()
            }
        }
    }

    fun button(name: String, down: Boolean) {
        val x = px
        val y = py
        main.post { onButton(name, down, x, y) }
    }

    fun wheel(dx: Int, dy: Int) {
        main.post { onWheel(dx, dy) }
    }

    fun key(hid: Int, down: Boolean, text: String?) {
        main.post { onKey(hid, down, text) }
    }

    fun leave() {
        main.post {
            press = null
            mods = 0
            wheelX = 0
            wheelY = 0
            removeCursor()
        }
    }

    // ----- the pointer -------------------------------------------------------

    private fun showCursor() {
        if (cursor != null) return
        val view = CursorView(this)
        val params = WindowManager.LayoutParams(
            view.w, view.h,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE or
                WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or
                WindowManager.LayoutParams.FLAG_LAYOUT_IN_SCREEN or
                WindowManager.LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT,
        ).apply {
            gravity = Gravity.TOP or Gravity.START
            windowAnimations = 0
            if (Build.VERSION.SDK_INT >= 30) {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            } else if (Build.VERSION.SDK_INT >= 28) {
                layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            }
            x = px - view.tip
            y = py - view.tip
        }
        try {
            wm.addView(view, params)
            cursor = view
            lp = params
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "pointer: $e")
        }
    }

    private fun place() {
        press?.to(px, py)
        val view = cursor ?: return
        val params = lp ?: return
        params.x = px - view.tip
        params.y = py - view.tip
        try {
            wm.updateViewLayout(view, params)
        } catch (_: Exception) {
        }
    }

    private fun removeCursor() {
        val view = cursor ?: return
        cursor = null
        lp = null
        try {
            wm.removeView(view)
        } catch (_: Exception) {
        }
    }

    // ----- buttons: taps, long presses, swipes -------------------------------

    private fun onButton(name: String, down: Boolean, x: Int, y: Int) {
        when (name) {
            "Left" -> if (down) {
                press = Press(x, y, SystemClock.uptimeMillis(), ViewConfiguration.get(this).scaledTouchSlop.toFloat())
                cursor?.pressed(true)
            } else {
                cursor?.pressed(false)
                press?.let { finish(it) }
                press = null
            }
            "Right", "Back" -> if (down) performGlobalAction(GLOBAL_ACTION_BACK)
            "Middle" -> if (down) performGlobalAction(GLOBAL_ACTION_HOME)
            "Forward" -> if (down) performGlobalAction(GLOBAL_ACTION_RECENTS)
        }
    }

    /** The button came up: replay the press as a touch, at the speed it was made. */
    private fun finish(p: Press) {
        val held = SystemClock.uptimeMillis() - p.at
        val stroke = if (!p.far) {
            val dot = Path().apply { moveTo(p.x.toFloat(), p.y.toFloat()) }
            val longPress = ViewConfiguration.getLongPressTimeout().toLong()
            val duration = if (held >= longPress) max(held, longPress + 100).coerceAtMost(3000) else 40L
            GestureDescription.StrokeDescription(dot, 0, duration)
        } else {
            GestureDescription.StrokeDescription(p.path, 0, held.coerceIn(60, 5000))
        }
        dispatch(stroke)
    }

    private fun dispatch(stroke: GestureDescription.StrokeDescription, then: (() -> Unit)? = null) {
        val callback = then?.let {
            object : AccessibilityService.GestureResultCallback() {
                override fun onCompleted(gestureDescription: GestureDescription?) = it()
            }
        }
        try {
            dispatchGesture(GestureDescription.Builder().addStroke(stroke).build(), callback, null)
        } catch (e: Exception) {
            Log.w(CoreHub.TAG, "gesture: $e")
        }
    }

    // ----- the wheel: short swipes that stop where they end ------------------

    private fun onWheel(dx: Int, dy: Int) {
        wheelX += dx
        wheelY += dy
        if (!wheelPending) {
            wheelPending = true
            main.postDelayed(flushWheel, 50)
        }
    }

    private fun scroll() {
        wheelPending = false
        val (w, h) = screenSize()
        // Positive = up / right (1/120ths of a notch): the finger moves down / left.
        val per = resources.displayMetrics.density * 72f
        val dy = (wheelY / 120f * per).coerceIn(-h * 0.5f, h * 0.5f)
        val dx = (-wheelX / 120f * per).coerceIn(-w * 0.5f, w * 0.5f)
        wheelX = 0
        wheelY = 0
        if (abs(dx) < 1 && abs(dy) < 1 || w < 8 || h < 8) return
        // From the pointer, moved in just enough for the whole swipe to fit.
        val sx = px.toFloat().coerceIn(1 + max(0f, -dx), w - 2 - max(0f, dx))
        val sy = py.toFloat().coerceIn(1 + max(0f, -dy), h - 2 - max(0f, dy))
        val ex = sx + dx
        val ey = sy + dy
        val path = Path().apply {
            moveTo(sx, sy)
            lineTo(ex, ey)
        }
        val duration = (hypot(dx, dy) / per * 60 + 90).toLong().coerceAtMost(400)
        val swipe = GestureDescription.StrokeDescription(path, 0, duration, true)
        // Holding still before lifting stops the list there instead of flinging it.
        dispatch(swipe) {
            val hold = Path().apply { moveTo(ex, ey) }
            dispatch(swipe.continueStroke(hold, 0, 80, false))
        }
    }

    private fun screenSize(): Pair<Float, Float> {
        val dm = DisplayMetrics()
        val display = getSystemService(DisplayManager::class.java)?.getDisplay(Display.DEFAULT_DISPLAY)
        @Suppress("DEPRECATION")
        display?.getRealMetrics(dm)
        return dm.widthPixels.toFloat() to dm.heightPixels.toFloat()
    }

    // ----- the keyboard ------------------------------------------------------

    private fun onKey(hid: Int, down: Boolean, text: String?) {
        val bit = modifier(hid)
        if (bit != 0) {
            mods = if (down) mods or bit else mods and bit.inv()
            if (down && bit == GUI) performGlobalAction(GLOBAL_ACTION_HOME)
            return
        }
        if (!down) return
        val ctrl = mods and CTRL != 0
        val alt = mods and ALT != 0
        when {
            hid == HID_ESC -> performGlobalAction(GLOBAL_ACTION_BACK)
            // Ctrl+Alt is AltGr on many PC layouts: that types.
            ctrl && !alt -> shortcut(hid)
            hid in EDIT_KEYS -> editKey(hid, mods and SHIFT != 0)
            text != null && text.isNotEmpty() && text.none { it.isISOControl() } -> type(text)
        }
    }

    private fun modifier(hid: Int): Int = when (hid) {
        0xE0, 0xE4 -> CTRL
        0xE1, 0xE5 -> SHIFT
        0xE2, 0xE6 -> ALT
        0xE3, 0xE7 -> GUI
        else -> 0
    }

    private fun type(text: String) {
        if (Build.VERSION.SDK_INT >= 33) {
            val ic = inputMethod?.currentInputConnection
            if (ic != null) {
                ic.commitText(text, 1, null)
                return
            }
        }
        editField { t, s, e -> Edit(t.replaceRange(s, e, text), s + text.length) }
    }

    private fun shortcut(hid: Int) {
        val menu = when (hid) {
            0x04 -> android.R.id.selectAll
            0x06 -> android.R.id.copy
            0x19 -> android.R.id.paste
            0x1B -> android.R.id.cut
            else -> return
        }
        if (Build.VERSION.SDK_INT >= 33) {
            val ic = inputMethod?.currentInputConnection
            if (ic != null) {
                ic.performContextMenuAction(menu)
                return
            }
        }
        val node = focusedField() ?: return
        when (menu) {
            android.R.id.selectAll -> editField { t, _, _ -> Edit(t, 0, t.length) }
            android.R.id.copy -> node.performAction(AccessibilityNodeInfo.ACTION_COPY)
            android.R.id.paste -> node.performAction(AccessibilityNodeInfo.ACTION_PASTE)
            android.R.id.cut -> node.performAction(AccessibilityNodeInfo.ACTION_CUT)
        }
    }

    /** Enter, Backspace, arrows and the like. */
    private fun editKey(hid: Int, shift: Boolean) {
        if (Build.VERSION.SDK_INT >= 33) {
            val ic = inputMethod?.currentInputConnection
            if (ic != null) {
                val code = KEYCODES[hid] ?: return
                val meta = if (shift) KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON else 0
                val now = SystemClock.uptimeMillis()
                ic.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN, code, 0, meta))
                ic.sendKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP, code, 0, meta))
                return
            }
        }
        val node = focusedField()
        if (node == null) {
            // Nothing to type in: the arrows and page keys scroll.
            when (hid) {
                HID_UP -> onWheel(0, 120)
                HID_DOWN -> onWheel(0, -120)
                HID_PAGE_UP -> onWheel(0, 480)
                HID_PAGE_DOWN -> onWheel(0, -480)
            }
            return
        }
        when (hid) {
            HID_ENTER -> if (node.isMultiLine) {
                type("\n")
            } else if (Build.VERSION.SDK_INT >= 30) {
                node.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_IME_ENTER.id)
            }
            HID_TAB -> node.focusSearch(View.FOCUS_FORWARD)?.performAction(AccessibilityNodeInfo.ACTION_FOCUS)
            HID_BACKSPACE -> editField { t, s, e ->
                when {
                    s != e -> Edit(t.removeRange(s, e), s)
                    s > 0 -> Edit(t.removeRange(s - 1, s), s - 1)
                    else -> null
                }
            }
            HID_DELETE -> editField { t, s, e ->
                when {
                    s != e -> Edit(t.removeRange(s, e), s)
                    e < t.length -> Edit(t.removeRange(e, e + 1), s)
                    else -> null
                }
            }
            HID_LEFT -> editField { t, s, e ->
                when {
                    shift -> Edit(t, max(s - 1, 0), e)
                    s != e -> Edit(t, s)
                    else -> Edit(t, max(s - 1, 0))
                }
            }
            HID_RIGHT -> editField { t, s, e ->
                when {
                    shift -> Edit(t, s, minOf(e + 1, t.length))
                    s != e -> Edit(t, e)
                    else -> Edit(t, minOf(e + 1, t.length))
                }
            }
            HID_HOME -> editField { t, _, e -> if (shift) Edit(t, 0, e) else Edit(t, 0) }
            HID_END -> editField { t, s, _ -> if (shift) Edit(t, s, t.length) else Edit(t, t.length) }
        }
    }

    /** New text of a field, and the selection after it. */
    private class Edit(val text: String, val start: Int, val end: Int = start)

    private fun focusedField(): AccessibilityNodeInfo? =
        findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.takeIf { it.isEditable }

    /**
     * Changes the focused text field directly: Android 12 and older, where
     * an accessibility service can't type the way a keyboard does.
     */
    private fun editField(change: (text: String, start: Int, end: Int) -> Edit?) {
        val node = focusedField() ?: return
        val text = if (node.isShowingHintText) "" else node.text?.toString().orEmpty()
        var s = node.textSelectionStart
        var e = node.textSelectionEnd
        if (s < 0 || e < 0) {
            s = text.length
            e = text.length
        }
        s = s.coerceIn(0, text.length)
        e = e.coerceIn(0, text.length)
        if (s > e) s = e.also { e = s }
        val edit = change(text, s, e) ?: return
        if (edit.text != text) {
            val args = Bundle().apply {
                putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, edit.text)
            }
            node.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, args)
        }
        val args = Bundle().apply {
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_START_INT, edit.start.coerceIn(0, edit.text.length))
            putInt(AccessibilityNodeInfo.ACTION_ARGUMENT_SELECTION_END_INT, edit.end.coerceIn(0, edit.text.length))
        }
        node.performAction(AccessibilityNodeInfo.ACTION_SET_SELECTION, args)
    }

    private companion object {
        const val CTRL = 1
        const val SHIFT = 2
        const val ALT = 4
        const val GUI = 8

        // USB HID keyboard usages, as the PCs send them.
        const val HID_ENTER = 0x28
        const val HID_ESC = 0x29
        const val HID_BACKSPACE = 0x2A
        const val HID_TAB = 0x2B
        const val HID_HOME = 0x4A
        const val HID_PAGE_UP = 0x4B
        const val HID_DELETE = 0x4C
        const val HID_END = 0x4D
        const val HID_PAGE_DOWN = 0x4E
        const val HID_RIGHT = 0x4F
        const val HID_LEFT = 0x50
        const val HID_DOWN = 0x51
        const val HID_UP = 0x52

        val KEYCODES = mapOf(
            HID_ENTER to KeyEvent.KEYCODE_ENTER,
            HID_BACKSPACE to KeyEvent.KEYCODE_DEL,
            HID_TAB to KeyEvent.KEYCODE_TAB,
            HID_HOME to KeyEvent.KEYCODE_MOVE_HOME,
            HID_PAGE_UP to KeyEvent.KEYCODE_PAGE_UP,
            HID_DELETE to KeyEvent.KEYCODE_FORWARD_DEL,
            HID_END to KeyEvent.KEYCODE_MOVE_END,
            HID_PAGE_DOWN to KeyEvent.KEYCODE_PAGE_DOWN,
            HID_RIGHT to KeyEvent.KEYCODE_DPAD_RIGHT,
            HID_LEFT to KeyEvent.KEYCODE_DPAD_LEFT,
            HID_DOWN to KeyEvent.KEYCODE_DPAD_DOWN,
            HID_UP to KeyEvent.KEYCODE_DPAD_UP,
        )
        val EDIT_KEYS = KEYCODES.keys
    }
}

/** The PC's pointer: a Mac-style arrow, black with a white edge and a soft shadow. */
private class CursorView(ctx: Context) : View(ctx) {
    private val d = ctx.resources.displayMetrics.density
    private val pad = 4 * d

    /** Where the arrow's tip is, from the view's top left (both ways). */
    val tip = pad.roundToInt()
    val w = (13 * d + 2 * pad).roundToInt()
    val h = (20 * d + 2 * pad).roundToInt()

    private val arrow = Path().apply {
        moveTo(0f, 0f)
        lineTo(0f, 16f)
        lineTo(3.8f, 12.4f)
        lineTo(6.4f, 18.6f)
        lineTo(9.1f, 17.5f)
        lineTo(6.5f, 11.4f)
        lineTo(11.6f, 11.4f)
        close()
        transform(Matrix().apply {
            setScale(d, d)
            postTranslate(pad, pad)
        })
    }
    private val shadow = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = 0x55000000
        maskFilter = BlurMaskFilter(1.6f * d, BlurMaskFilter.Blur.NORMAL)
    }
    private val edge = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.WHITE
        style = Paint.Style.STROKE
        strokeWidth = 2.4f * d
        strokeJoin = Paint.Join.ROUND
    }
    private val fill = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.BLACK }
    private var down = false

    init {
        // The blur needs software drawing on older Androids; the view is tiny.
        setLayerType(LAYER_TYPE_SOFTWARE, null)
    }

    fun pressed(on: Boolean) {
        down = on
        invalidate()
    }

    override fun onDraw(c: Canvas) {
        c.save()
        if (down) c.scale(0.86f, 0.86f, pad, pad)
        c.save()
        c.translate(0f, 0.9f * d)
        c.drawPath(arrow, shadow)
        c.restore()
        c.drawPath(arrow, edge)
        c.drawPath(arrow, fill)
        c.restore()
    }
}
