package app.intercourse

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.net.Uri
import android.os.Build
import android.webkit.MimeTypeMap
import org.json.JSONObject

/** Notifications: the ongoing status, pairing and file requests, received files. */
object Notes {
    private const val CH_STATUS = "status"
    private const val CH_ASK = "requests"
    private const val CH_FILES = "files"
    private const val CH_CAMERA = "camera"
    private const val CH_SCREEN = "screen"
    private const val CH_PROGRESS = "transfers"
    const val ID_STATUS = 1
    const val ID_CAMERA = 2
    private const val ID_CONTROL_PAUSED = 3
    const val ID_SCREEN = 3
    private const val ACCENT = 0xFF007AFF.toInt()

    fun pairId(pairId: Long) = 100_000 + (pairId % 100_000).toInt()
    fun offerId(transferId: Long) = 200_000 + (transferId % 100_000).toInt()
    fun doneId(transferId: Long) = 300_000 + (transferId % 100_000).toInt()
    fun cameraAskId(device: String) = 400_000 + (device.hashCode() and 0x7fff) * 2
    fun screenAskId(device: String) = 500_000 + (device.hashCode() and 0x7fff) * 2

    private fun nm(ctx: Context) = ctx.getSystemService(NotificationManager::class.java)

    fun channels(ctx: Context) {
        nm(ctx).createNotificationChannels(
            listOf(
                NotificationChannel(CH_STATUS, "Connection", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Shows that Intercourse is on and which devices are connected."
                    setShowBadge(false)
                },
                NotificationChannel(CH_ASK, "Pairing and file requests", NotificationManager.IMPORTANCE_HIGH).apply {
                    description = "Another device wants to pair or send files."
                },
                NotificationChannel(CH_FILES, "Received files", NotificationManager.IMPORTANCE_DEFAULT).apply {
                    description = "Files that arrived from your other devices."
                },
                NotificationChannel(CH_PROGRESS, "File transfers", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Shows how far a file being sent or received has got."
                    setShowBadge(false)
                },
                NotificationChannel(CH_CAMERA, "Camera in use", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Shows while a PC uses this phone's camera and mic, with a Stop button."
                    setShowBadge(false)
                },
                NotificationChannel(CH_SCREEN, "Screen sharing", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Shows while a PC sees this phone's screen, with a Stop button."
                    setShowBadge(false)
                },
            ),
        )
    }

    private fun openApp(ctx: Context): PendingIntent = PendingIntent.getActivity(
        ctx, 0,
        Intent(ctx, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_NEW_TASK),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    private fun base(ctx: Context, channel: String) = Notification.Builder(ctx, channel)
        .setSmallIcon(R.drawable.ic_stat_intercourse)
        .setColor(ACCENT)
        .setContentIntent(openApp(ctx))

    private fun action(ctx: Context, title: String, pi: PendingIntent) =
        Notification.Action.Builder(Icon.createWithResource(ctx, R.drawable.ic_stat_intercourse), title, pi).build()

    fun status(ctx: Context, title: String, text: String?): Notification {
        val send = PendingIntent.getActivity(
            ctx, 1, Intent(ctx, ClipActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE,
        )
        val b = base(ctx, CH_STATUS)
            .setContentTitle(title)
            .setOngoing(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(action(ctx, "Send Clipboard", send))
        if (text != null) b.setContentText(text)
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return b.build()
    }

    fun showStatus(ctx: Context, title: String, text: String?) = nm(ctx).notify(ID_STATUS, status(ctx, title, text))

    fun pair(ctx: Context, p: JSONObject) {
        val id = p.getLong("pair_id")
        val name = p.getJSONObject("device").getString("name")
        val code = p.getString("code")
        val n = base(ctx, CH_ASK)
            .setContentTitle("Pair with $name?")
            .setContentText("Code $code")
            .setStyle(Notification.BigTextStyle().bigText("Code $code\nCheck that $name shows the same code."))
            .setCategory(Notification.CATEGORY_STATUS)
            .setTimeoutAfter(180_000)
            .addAction(action(ctx, "Cancel", ActionReceiver.pair(ctx, id, false)))
            .addAction(action(ctx, "Pair", ActionReceiver.pair(ctx, id, true)))
            .build()
        nm(ctx).notify(pairId(id), n)
    }

    fun fileOffer(ctx: Context, f: JSONObject) {
        val id = f.getLong("transfer_id")
        val from = f.getString("from_name")
        val count = f.getInt("file_count")
        val names = f.optJSONArray("names")
        val what = if (count == 1 && names != null && names.length() > 0) names.getString(0) else "$count files"
        val n = base(ctx, CH_ASK)
            .setContentTitle("$from wants to send $what")
            .setContentText(sizeText(f.getLong("total_bytes")))
            .setTimeoutAfter(290_000)
            .addAction(action(ctx, "Decline", ActionReceiver.files(ctx, id, false)))
            .addAction(action(ctx, "Accept", ActionReceiver.files(ctx, id, true)))
            .build()
        nm(ctx).notify(offerId(id), n)
    }

    /**
     * "Desktop wants to use your camera": Allow / Don't Allow. Also when the user
     * allowed it before but Android needs a tap to start a camera from the background.
     */
    fun cameraAsk(ctx: Context, device: String, name: String, opts: CamOpts, ask: Boolean) {
        val id = cameraAskId(device)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val open = PendingIntent.getActivity(ctx, id, CameraActivity.intent(ctx, device, name, opts, ask, accepted = false), flags)
        val allow = PendingIntent.getActivity(ctx, id + 1, CameraActivity.intent(ctx, device, name, opts, ask, accepted = true), flags)
        val what = if (opts.mic) "camera and mic" else "camera"
        val n = base(ctx, CH_ASK)
            .setContentTitle(if (ask) "$name wants to use your $what" else "Start your $what for $name?")
            .setContentText(if (ask) "It shows on $name until you stop it." else "Android needs a tap to turn the camera on.")
            .setContentIntent(open)
            .setAutoCancel(true)
            .setCategory(Notification.CATEGORY_STATUS)
            .setTimeoutAfter(120_000)
            .addAction(action(ctx, if (ask) "Don't Allow" else "Not Now", ActionReceiver.cameraNo(ctx, device)))
            .addAction(action(ctx, if (ask) "Allow" else "Start", allow))
            .build()
        nm(ctx).notify(id, n)
    }

    /** Ongoing while a PC sees the camera, with Stop. */
    fun cameraOn(ctx: Context, name: String, mic: Boolean): Notification {
        val b = base(ctx, CH_CAMERA)
            .setContentTitle("${if (mic) "Camera & mic" else "Camera"} in use by $name")
            .setContentText(if (mic) "$name sees and hears this phone." else "$name sees this phone's camera.")
            .setOngoing(true)
            .setUsesChronometer(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(action(ctx, "Stop", CameraService.stopIntent(ctx)))
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return b.build()
    }

    /**
     * "Desktop wants to see your screen": Don't Share / Share. Share goes
     * straight to Android's own question, which it asks every time.
     */
    fun screenAsk(ctx: Context, device: String, name: String, opts: ShareOpts, ask: Boolean) {
        val id = screenAskId(device)
        val flags = PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        val open = PendingIntent.getActivity(ctx, id, ScreenAskActivity.intent(ctx, device, name, opts, ask), flags)
        val share = PendingIntent.getActivity(ctx, id + 1, ScreenAskActivity.intent(ctx, device, name, opts, ask = false), flags)
        val n = base(ctx, CH_ASK)
            .setContentTitle("$name wants to see your screen")
            .setContentText("It shows on $name until you stop it.")
            .setContentIntent(open)
            .setAutoCancel(true)
            .setCategory(Notification.CATEGORY_STATUS)
            .setTimeoutAfter(120_000)
            .addAction(action(ctx, "Don't Share", ActionReceiver.screenNo(ctx, device)))
            .addAction(action(ctx, "Share", share))
            .build()
        nm(ctx).notify(id, n)
    }

    /** Ongoing while a PC sees the screen, with Stop. */
    fun screenOn(ctx: Context, name: String): Notification {
        val b = base(ctx, CH_SCREEN)
            .setContentTitle("Screen shared with $name")
            .setContentText("$name sees everything on this screen.")
            .setOngoing(true)
            .setUsesChronometer(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(action(ctx, "Stop", ScreenService.stopIntent(ctx)))
        if (Build.VERSION.SDK_INT >= 31) b.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        return b.build()
    }

    /** "Received from Desktop": tapping opens the file (or the downloads list for several). */
    fun received(ctx: Context, transferId: Long, from: String, name: String, uri: Uri?) {
        val view = if (uri != null) {
            val ext = name.substringAfterLast('.', "").lowercase()
            val mime = MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext) ?: "*/*"
            Intent(Intent.ACTION_VIEW).setDataAndType(uri, mime)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
        } else {
            Intent(android.app.DownloadManager.ACTION_VIEW_DOWNLOADS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        val pi = PendingIntent.getActivity(ctx, doneId(transferId), view, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val n = base(ctx, CH_FILES)
            .setContentTitle("Received from $from")
            .setContentText(name)
            .setContentIntent(pi)
            .setAutoCancel(true)
            .build()
        nm(ctx).notify(doneId(transferId), n)
    }

    /** "Receiving from Desktop", with a progress bar. Uses the id of the result notification, which replaces it. */
    fun progress(ctx: Context, transferId: Long, name: String, incoming: Boolean, done: Long, total: Long) {
        val percent = (done * 100 / total.coerceAtLeast(1)).toInt().coerceIn(0, 100)
        val title = if (incoming) "Receiving from $name" else "Sending to $name"
        val text = if (!incoming && done >= total) {
            "Waiting for $name to finish saving…"
        } else {
            "${sizeText(done)} of ${sizeText(total)}"
        }
        val n = base(ctx, CH_PROGRESS)
            .setContentTitle(title)
            .setContentText(text)
            .setProgress(100, percent, false)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .setCategory(Notification.CATEGORY_PROGRESS)
            .build()
        nm(ctx).notify(doneId(transferId), n)
    }

    /** The mouse control service turned itself off because a payment app opened. */
    fun controlPaused(ctx: Context) {
        val open = PendingIntent.getActivity(
            ctx, ID_CONTROL_PAUSED,
            Intent(android.provider.Settings.ACTION_ACCESSIBILITY_SETTINGS).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val text = "Payment apps don't work while a PC can control this phone, so Intercourse turned that off. " +
            "Tap to turn it on again when you need a PC's mouse here. " +
            "If the payment app still warns you, close it from Recents and open it again."
        val n = base(ctx, CH_FILES)
            .setContentTitle("Mouse control turned off for payments")
            .setContentText(text)
            .setStyle(Notification.BigTextStyle().bigText(text))
            .setContentIntent(open)
            .setAutoCancel(true)
            .build()
        nm(ctx).notify(ID_CONTROL_PAUSED, n)
    }

    fun simple(ctx: Context, id: Int, title: String, text: String?) {
        val b = base(ctx, CH_FILES).setContentTitle(title).setAutoCancel(true)
        if (!text.isNullOrBlank()) b.setContentText(text)
        nm(ctx).notify(id, b.build())
    }

    fun cancel(ctx: Context, id: Int) = nm(ctx).cancel(id)

    fun sizeText(bytes: Long): String {
        val units = arrayOf("bytes", "KB", "MB", "GB")
        var v = bytes.toDouble()
        var u = 0
        while (v >= 1000 && u < units.size - 1) {
            v /= 1000
            u++
        }
        return if (u == 0) "$bytes bytes" else if (v < 10) "%.1f %s".format(v, units[u]) else "%.0f %s".format(v, units[u])
    }
}
