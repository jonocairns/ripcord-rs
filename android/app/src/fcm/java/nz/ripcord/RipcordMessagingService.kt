package nz.ripcord

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.PackageManager
import androidx.core.app.NotificationCompat
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking

private const val OPEN = "nz.ripcord.OPEN_ALERT"
private val fields = listOf("kind", "serverId", "userId", "channelId", "messageId")

fun MainActivity.handleNotification(intent: Intent) {
    if (intent.action != OPEN || intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
    intent.action = null
    // MainActivity is exported. Accept only our own immutable PendingIntent,
    // then check current preferences and membership over the authenticated socket.
    val key = Push.local.getString("tapKey", null) ?: return
    if (intent.getStringExtra("tapKey") != key) return
    val alert = PushAlert.parse(fields.associateWith { intent.getStringExtra(it).orEmpty() }) ?: return
    if (!Push.permitted() || Push.local.getString("recipient", null) != "${alert.user}@${alert.server}") return
    Push.tap = alert
    Push.current?.reload()
}

class RipcordMessagingService : FirebaseMessagingService() {
    override fun onNewToken(token: String) {
        // Re-read the SDK's latest token after any in-flight edit. If this is a
        // cold start, the restored session does the same on its first refresh.
        Push.scope.launch { Push.current?.tokenChanged(token) }
    }

    override fun onMessageReceived(message: RemoteMessage) {
        val alert = PushAlert.parse(message.data) ?: return
        // FCM invokes this on a worker and can stop the process on return.
        // Only wait for local state (at most one second for a brand-new DM).
        runBlocking(Dispatchers.Main.immediate) {
            val active = Push.current
            if (active != null) {
                active.waitForDirect(alert)
                if (Push.current !== active || !alert.matches(active.session.state.value)) return@runBlocking
                if (Push.foreground && active.session.visibleChannel.value == alert.channel) return@runBlocking
                val settings = active.settings
                if (settings != null && !alert.canPresent(active.session.state.value, settings, active::canJoin)) {
                    return@runBlocking
                }
            }
            if (Push.local.getString("recipient", null) != "${alert.user}@${alert.server}") return@runBlocking
            val key = Push.local.getString("tapKey", null) ?: return@runBlocking
            if (!Push.permitted() || checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) !=
                PackageManager.PERMISSION_GRANTED) return@runBlocking

            Push.manager.createNotificationChannel(
                NotificationChannel(Push.CHANNEL, "Messages and voice", NotificationManager.IMPORTANCE_HIGH),
            )
            val open = Intent(this@RipcordMessagingService, MainActivity::class.java).apply {
                action = OPEN
                identifier = alert.channel.toString()
                flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
                putExtra("tapKey", key)
                for (field in fields) putExtra(field, message.data[field])
            }
            val pending = PendingIntent.getActivity(
                this@RipcordMessagingService, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
            )
            val builder = NotificationCompat.Builder(this@RipcordMessagingService, Push.CHANNEL)
                .setSmallIcon(android.R.drawable.stat_notify_chat)
                .setContentTitle("Ripcord")
                .setContentText(alert.kind.body)
                .setVisibility(Notification.VISIBILITY_PRIVATE)
                .setContentIntent(pending)
                .setAutoCancel(true)
            if (Push.foreground) {
                val effects = getSharedPreferences("ripcord", MODE_PRIVATE).getBoolean("soundEffects", true)
                builder.setSilent(!alert.foregroundSound(active?.session?.status?.value, effects))
            }
            Push.manager.notify("push:${alert.channel}", 1, builder.build())
        }
    }
}
