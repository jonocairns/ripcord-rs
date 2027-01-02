package nz.ripcord.voice

import android.app.ActivityManager
import android.app.Application
import android.app.ForegroundServiceStartNotAllowedException
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
import android.content.pm.ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE
import androidx.core.app.NotificationCompat
import androidx.core.app.Person
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ProcessLifecycleOwner
import kotlinx.coroutines.CompletableDeferred
import nz.ripcord.R
import java.util.UUID

internal const val CALL_NOTIFICATION = 4910
private const val CHANNEL = "voice-call"
private val CALL_ICON = R.drawable.ripcord_mark
private const val LEAVE = "Leave"
private const val MUTE = "Mute"
private const val UNMUTE = "Unmute"

internal fun foregroundTypes(maySpeak: Boolean, granted: Boolean, visible: Boolean): Int =
    FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK or
        if (maySpeak && granted && visible) FOREGROUND_SERVICE_TYPE_MICROPHONE else 0

/** A cancelled foreground start still owes Android a promotion. When a
 * replacement is queued, only its own start may attach to that call. */
internal enum class ForegroundStart { ATTACH, PROMOTE_AND_STOP, PROMOTE_AND_WAIT }

internal fun foregroundStart(requested: String?, active: String?): ForegroundStart = when {
    active == null -> ForegroundStart.PROMOTE_AND_STOP
    requested != active -> ForegroundStart.PROMOTE_AND_WAIT
    else -> ForegroundStart.ATTACH
}

// No actions or launch intent: this start has no usable call notification.
private fun VoiceCallService.promotePendingStart() {
    val notice = NotificationCompat.Builder(this, CHANNEL)
        .setSmallIcon(CALL_ICON).setContentTitle("Voice call").setSilent(true).build()
    try {
        startForeground(CALL_NOTIFICATION, notice, FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
    } catch (_: ForegroundServiceStartNotAllowedException) {
        // Android withdrew the exemption. This start is already being retired.
    } catch (_: SecurityException) {
        // Even playback was denied. Never start media for this request.
    }
}

internal fun visible(): Boolean {
    // ProcessLifecycleOwner delays ON_STOP during configuration changes. Don't use
    // that grace period to claim a while-in-use permission from the background.
    val process = ActivityManager.RunningAppProcessInfo()
    ActivityManager.getMyMemoryState(process)
    return (process.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_FOREGROUND ||
        process.importance == ActivityManager.RunningAppProcessInfo.IMPORTANCE_VISIBLE) &&
        ProcessLifecycleOwner.get().lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)
}

internal data class CallNotice(
    val name: String,
    val muted: Boolean,
    val reconnecting: Boolean,
    val canSpeak: Boolean,
    val canRecord: Boolean,
    /** Before the call connects, [muted] is what the join asked for. */
    val joining: Boolean = false,
) {
    val text: String get() = listOfNotNull(
        "Joining".takeIf { joining }, "Reconnecting".takeIf { reconnecting }, if (muted) "Muted" else "Mic on",
    ).joinToString(" · ")
    val action: String? get() = when {
        !canSpeak -> null
        muted -> UNMUTE
        else -> MUTE
    }
    val openToUnmute: Boolean get() = muted && !canRecord
}

/** Main-thread ownership. A stale action must never unmute or leave a later call. */
internal class CallForeground(
    val voice: VoiceCall,
    private val app: Application,
    private val channel: Long,
    private val maySpeak: Boolean,
) {
    val id = UUID.randomUUID().toString()
    val started = CompletableDeferred<Boolean>()
    var service: VoiceCallService? = null
    private var types = 0
    private var standard = false
    private var last: CallNotice? = null
    private val notifications = app.getSystemService(NotificationManager::class.java)
    lateinit var notification: Notification
        private set

    fun start() {
        active = this
        notifications.createNotificationChannel(NotificationChannel(CHANNEL, "Voice calls", NotificationManager.IMPORTANCE_DEFAULT).apply {
            setSound(null, null)
        })
        app.startForegroundService(intent(null))
    }

    fun stop() {
        if (active !== this) return
        active = null
        started.cancel()
        // Before attach, onStartCommand must promote the service first.
        service?.stopSelf()
    }

    fun attach(instance: VoiceCallService) {
        service = instance
        val initial = foregroundTypes(maySpeak, voice.micPermissionGranted(), visible())
        val ready = post(initial) || (initial != FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK && post(FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK))
        // Building both styles can fail before either reaches startForeground.
        if (!ready) instance.promotePendingStart()
        started.complete(ready)
    }

    fun enableMicrophone(): Boolean {
        if (!voice.micPermissionGranted()) return false
        if (types and FOREGROUND_SERVICE_TYPE_MICROPHONE != 0) return true
        val upgraded = foregroundTypes(voice.call.value.canSpeak, true, visible())
        return upgraded != FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK && post(upgraded)
    }

    fun refresh() {
        if (types != 0 && notice(types) != last) post(types)
    }

    private fun notice(types: Int): CallNotice {
        val state = voice.call.value
        // The token's sources arrive with the connection, so until then the
        // microphone reads as muted whatever the join asked for.
        val joining = state.channelId == null
        return CallNotice(voice.channelName(channel), if (joining) state.muteIntent || state.deafened else state.micMuted,
            state.reconnecting, state.canSpeak && !joining,
            types and FOREGROUND_SERVICE_TYPE_MICROPHONE != 0 && voice.micPermissionGranted(), joining)
    }

    private fun post(next: Int, useStandard: Boolean = standard): Boolean {
        val service = service ?: return false
        val notice = notice(next)
        try {
            val built = build(notice, useStandard)
            if (types != next) service.startForeground(CALL_NOTIFICATION, built, next)
            else notifications.notify(CALL_NOTIFICATION, built)
            types = next
            standard = useStandard
            notification = built
            last = notice
            return true
        } catch (_: RuntimeException) {
            // Only remember the fallback if it works with the same types.
            // A refused microphone type should leave playback in CallStyle.
            return !useStandard && post(next, useStandard = true)
        }
    }

    private fun intent(action: String?) = Intent(app, VoiceCallService::class.java)
        .setAction(action).setIdentifier(id)

    private fun openChannel(): Intent = requireNotNull(app.packageManager.getLaunchIntentForPackage(app.packageName))
        .putExtra("channelId", channel).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)

    private fun build(notice: CallNotice, standard: Boolean): Notification {
        val flags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val open = PendingIntent.getActivity(app, 0, openChannel(), flags)
        val leave = PendingIntent.getService(app, 0, intent(LEAVE), flags)
        val builder = NotificationCompat.Builder(app, CHANNEL)
            .setSmallIcon(CALL_ICON)
            .setContentTitle(notice.name).setContentText(notice.text).setContentIntent(open)
            .setOngoing(true).setOnlyAlertOnce(true).setRequestPromotedOngoing(true)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
        if (standard) builder.addAction(0, LEAVE, leave)
        else builder.setStyle(NotificationCompat.CallStyle.forOngoingCall(
            Person.Builder().setName(notice.name).build(), leave,
        ))
        notice.action?.let { action ->
            val pending = if (notice.openToUnmute) open else PendingIntent.getService(app, 0, intent(action), flags)
            builder.addAction(NotificationCompat.Action.Builder(0, action, pending)
                .setAuthenticationRequired(action == UNMUTE).build())
        }
        return builder.build()
    }

    companion object {
        var active: CallForeground? = null
            private set
    }
}

class VoiceCallService : Service() {
    override fun onBind(intent: Intent?) = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val owner = CallForeground.active
        if (intent != null && intent.action == null) {
            when (foregroundStart(intent.identifier, owner?.id)) {
                ForegroundStart.ATTACH -> checkNotNull(owner).attach(this)
                ForegroundStart.PROMOTE_AND_WAIT -> promotePendingStart()
                ForegroundStart.PROMOTE_AND_STOP -> {
                    promotePendingStart()
                    stopSelf(startId)
                }
            }
        } else if (owner == null) stopSelf(startId)
        else if (intent?.identifier == owner.id) {
            val voice = owner.voice
            when (intent.action) {
                LEAVE -> voice.leave()
                MUTE -> if (!voice.call.value.micMuted) voice.toggleMute()
                UNMUTE -> if (voice.call.value.micMuted && voice.micPermissionGranted()) voice.toggleMute()
            }
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        CallForeground.active?.takeIf { it.service === this }?.voice?.close()
        super.onDestroy()
    }
}
