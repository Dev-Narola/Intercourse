package app.intercourse

import android.app.KeyguardManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.BatteryManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import org.json.JSONObject

/**
 * Tells the core what this phone is doing: earbuds in or not (PC sound follows
 * them), battery, screen and lock. Sent only when something changed.
 */
class PhoneState(private val ctx: Context) {
    private val main = Handler(Looper.getMainLooper())
    private val audio = ctx.getSystemService(AudioManager::class.java)
    private var last: String? = null
    private var battery: Int? = null
    private var charging = false
    private var started = false

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(c: Context, i: Intent) {
            if (i.action == Intent.ACTION_BATTERY_CHANGED) {
                val level = i.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
                val scale = i.getIntExtra(BatteryManager.EXTRA_SCALE, 100)
                battery = if (level >= 0 && scale > 0) (level * 100 / scale).coerceIn(0, 100) else null
                val status = i.getIntExtra(BatteryManager.EXTRA_STATUS, -1)
                charging = status == BatteryManager.BATTERY_STATUS_CHARGING || status == BatteryManager.BATTERY_STATUS_FULL
            }
            report()
        }
    }

    private val devices = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(added: Array<out AudioDeviceInfo>) = report()
        override fun onAudioDevicesRemoved(removed: Array<out AudioDeviceInfo>) = report()
    }

    fun start() = main.post {
        if (started) return@post
        started = true
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_BATTERY_CHANGED)
            addAction(Intent.ACTION_SCREEN_ON)
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_USER_PRESENT)
        }
        if (Build.VERSION.SDK_INT >= 33) {
            ctx.registerReceiver(receiver, filter, Context.RECEIVER_NOT_EXPORTED)
        } else {
            ctx.registerReceiver(receiver, filter)
        }
        audio?.registerAudioDeviceCallback(devices, main)
        report()
    }

    fun stop() = main.post {
        if (!started) return@post
        started = false
        try {
            ctx.unregisterReceiver(receiver)
        } catch (_: Exception) {
        }
        audio?.unregisterAudioDeviceCallback(devices)
    }

    /** Earbuds, headphones or a headset: where personal sound should go. */
    fun headphones(): Boolean {
        val outs = audio?.getDevices(AudioManager.GET_DEVICES_OUTPUTS) ?: return false
        return outs.any { it.type in personal }
    }

    private val personal: Set<Int> = buildSet {
        add(AudioDeviceInfo.TYPE_BLUETOOTH_A2DP)
        add(AudioDeviceInfo.TYPE_WIRED_HEADPHONES)
        add(AudioDeviceInfo.TYPE_WIRED_HEADSET)
        add(AudioDeviceInfo.TYPE_USB_HEADSET)
        if (Build.VERSION.SDK_INT >= 31) add(AudioDeviceInfo.TYPE_BLE_HEADSET)
    }

    private fun report() {
        if (!started) return
        val power = ctx.getSystemService(PowerManager::class.java)
        val keyguard = ctx.getSystemService(KeyguardManager::class.java)
        val json = JSONObject()
            .put("locked", keyguard?.isKeyguardLocked ?: false)
            .put("screen_on", power?.isInteractive ?: true)
            .put("battery", battery ?: JSONObject.NULL)
            .put("charging", charging)
            .put("headphones", headphones())
            .toString()
        if (json == last) return
        last = json
        CoreHub.io.execute {
            val err = try {
                Native.setState(json)
            } catch (e: Throwable) {
                e.toString()
            }
            if (err != null) Log.w(CoreHub.TAG, "state: $err")
        }
    }
}
