package app.intercourse

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import org.json.JSONObject

/** "Pair" / "Accept" buttons on notifications. */
class ActionReceiver : BroadcastReceiver() {
    companion object {
        private const val PAIR = "app.intercourse.PAIR"
        private const val FILES = "app.intercourse.FILES"

        fun pair(ctx: Context, pairId: Long, accept: Boolean) = pending(ctx, PAIR, pairId, accept)
        fun files(ctx: Context, transferId: Long, accept: Boolean) = pending(ctx, FILES, transferId, accept)

        private fun pending(ctx: Context, action: String, id: Long, accept: Boolean): PendingIntent {
            val i = Intent(ctx, ActionReceiver::class.java).setAction(action)
                .putExtra("id", id).putExtra("accept", accept)
            val code = (id % 100_000).toInt() * 2 + if (accept) 1 else 0
            return PendingIntent.getBroadcast(ctx, code, i, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        }
    }

    override fun onReceive(ctx: Context, intent: Intent) {
        val id = intent.getLongExtra("id", -1)
        val accept = intent.getBooleanExtra("accept", false)
        if (id < 0) return
        val (req, note) = when (intent.action) {
            PAIR -> JSONObject().put("PairDecision", JSONObject().put("pair_id", id).put("accept", accept)) to Notes.pairId(id)
            FILES -> JSONObject().put("FileDecision", JSONObject().put("transfer_id", id).put("accept", accept)) to Notes.offerId(id)
            else -> return
        }
        Notes.cancel(ctx, note)
        val done = goAsync()
        CoreHub.io.execute {
            try {
                CoreHub.request(ctx.applicationContext, req.toString())
            } finally {
                done.finish()
            }
        }
    }
}

/** Starts Intercourse after the phone restarts or the app is updated. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(ctx: Context, intent: Intent) {
        when (intent.action) {
            Intent.ACTION_BOOT_COMPLETED, Intent.ACTION_MY_PACKAGE_REPLACED -> CoreService.start(ctx)
        }
    }
}
