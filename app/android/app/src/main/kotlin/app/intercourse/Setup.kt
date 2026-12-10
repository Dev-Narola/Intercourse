package app.intercourse

import android.Manifest
import android.app.Activity
import android.app.NotificationManager
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.provider.Settings

/** The setup checklist: only the rows this phone needs. */
object Setup {
    private val autostartBrands = setOf(
        "xiaomi", "redmi", "poco", "oppo", "realme", "oneplus", "vivo", "iqoo",
        "huawei", "honor", "meizu", "asus", "letv", "tecno", "infinix", "itel",
    )

    private fun item(id: String, title: String, why: String, done: Boolean, action: String) =
        mapOf("id" to id, "title" to title, "why" to why, "done" to done, "action" to action)

    fun items(a: Activity): List<Map<String, Any>> {
        val prefs = a.getSharedPreferences("ic", Activity.MODE_PRIVATE)
        val out = ArrayList<Map<String, Any>>()
        val notes = if (Build.VERSION.SDK_INT >= 33) {
            a.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
        } else {
            a.getSystemService(NotificationManager::class.java).areNotificationsEnabled()
        }
        out += item("notifications", "Notifications", "So pairing requests and received files reach you.", notes, "Allow")
        val pm = a.getSystemService(PowerManager::class.java)
        out += item(
            "battery", "Run in Background",
            "So your devices stay connected while the screen is off.",
            pm.isIgnoringBatteryOptimizations(a.packageName), "Allow",
        )
        val restricted = if (Build.VERSION.SDK_INT >= 33) {
            " If Android says it's restricted, open App info for Intercourse, tap ⋮ and allow restricted settings, then try again."
        } else {
            ""
        }
        out += if (Control.canSwitch(a)) {
            item(
                "control", "Mouse and Keyboard",
                "Turns on by itself when a PC's mouse comes over, and off again after, so payment apps keep working.",
                true, "Turn On",
            )
        } else {
            item(
                "control", "Mouse and Keyboard",
                "So a PC's mouse and keyboard can work this phone: turn on Intercourse in Accessibility. " +
                    "It turns itself off when a payment app opens.$restricted",
                Control.enabled(a), "Turn On",
            )
        }
        if (Build.MANUFACTURER.lowercase() in autostartBrands) {
            out += item(
                "autostart", "Auto Launch",
                "Turn on auto launch (or \"Allow background activity\") for Intercourse in App info, so it starts after a restart.",
                prefs.getBoolean("autostart_seen", false), "Open",
            )
        }
        return out
    }

    fun fix(a: Activity, id: String) {
        val prefs = a.getSharedPreferences("ic", Activity.MODE_PRIVATE)
        when (id) {
            "notifications" -> {
                val asked = prefs.getBoolean("notifications_asked", false)
                if (Build.VERSION.SDK_INT >= 33 &&
                    (!asked || a.shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS))
                ) {
                    prefs.edit().putBoolean("notifications_asked", true).apply()
                    a.requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 42)
                } else {
                    open(a, Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, a.packageName))
                }
            }
            "battery" -> {
                @Suppress("BatteryLife")
                val ask = Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:${a.packageName}"))
                if (!open(a, ask)) open(a, Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
            }
            "control" -> open(a, Intent(Settings.ACTION_ACCESSIBILITY_SETTINGS))
            "autostart" -> {
                prefs.edit().putBoolean("autostart_seen", true).apply()
                open(a, Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${a.packageName}")))
            }
        }
    }

    private fun open(a: Activity, i: Intent): Boolean = try {
        a.startActivity(i)
        true
    } catch (_: Exception) {
        false
    }
}
