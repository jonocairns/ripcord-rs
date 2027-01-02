package nz.ripcord

import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ClientState
import uniffi.ripcord.PushSettings
import uniffi.ripcord.TextAlertMode

/** Only routing IDs cross the provider boundary. Never display provider-supplied text. */
internal class PushAlert private constructor(
    val kind: Kind,
    val server: String,
    val user: Long,
    val channel: Long,
) {
    enum class Kind(val wire: String, val body: String) {
        DIRECT("direct-message", "You have a new direct message."),
        MESSAGE("channel-message", "You have a new channel message."),
        MENTION("mention", "Someone mentioned you."),
        VOICE("voice-activity", "Someone started a voice chat."),
    }

    companion object {
        fun parse(data: Map<String, String>): PushAlert? {
            val kind = Kind.entries.find { it.wire == data["kind"] } ?: return null
            val server = data["serverId"]?.takeIf { it.isNotBlank() } ?: return null
            val user = data["userId"]?.toLongOrNull()?.takeIf { it > 0 } ?: return null
            fun id(key: String) = data[key]?.toLongOrNull()?.takeIf {
                if (kind == Kind.DIRECT) it < 0 else it > 0
            }
            val channel = id("channelId") ?: return null
            if (kind != Kind.VOICE && id("messageId") == null) return null
            return PushAlert(kind, server, user, channel)
        }
    }

    fun matches(state: ClientState) = state.server.id == server && state.me.id == user &&
        !state.me.mustChangePassword

    fun allowed(state: ClientState, settings: PushSettings, canJoin: (Long) -> Boolean): Boolean {
        if (!matches(state) || !settings.enabled) return false
        val prefs = settings.preferences ?: return false
        return when (kind) {
            Kind.DIRECT -> {
                if (!prefs.directMessages || !state.supportsDirects) return false
                val direct = state.directs.find { it.id == channel && user in it.memberIds } ?: return false
                if (direct.kind == ChannelKind.GROUP_DIRECT) return true
                val peer = direct.memberIds.find { it != user } ?: return false
                direct.kind == ChannelKind.DIRECT && peer !in state.blockedUserIds &&
                    state.members.any { it.id == peer && !it.banned }
            }
            Kind.VOICE -> channel in prefs.voiceChannelIds && channel in settings.eligibleVoiceChannelIds &&
                state.channels.any { it.id == channel && it.kind == ChannelKind.VOICE } && canJoin(channel)
            Kind.MENTION, Kind.MESSAGE -> {
                val mode = prefs.textOverrides.find { it.channelId == channel }?.mode ?: prefs.defaultText
                (mode == TextAlertMode.ALL || (mode == TextAlertMode.MENTIONS && kind == Kind.MENTION)) &&
                    channel in settings.eligibleTextChannelIds &&
                    state.channels.any { it.id == channel && it.kind == ChannelKind.TEXT }
            }
        }
    }
}
