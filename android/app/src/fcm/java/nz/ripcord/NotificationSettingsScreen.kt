package nz.ripcord

import android.Manifest
import android.content.Intent
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ClientState
import uniffi.ripcord.ConnectionStatus
import uniffi.ripcord.PushPreferences
import uniffi.ripcord.TextAlertMode
import uniffi.ripcord.TextAlertOverride

@Composable
fun NotificationSettingsScreen(session: Session, state: ClientState, onBack: () -> Unit) {
    val registration = Push.current?.takeIf { it.session === session }
    val status by session.status.collectAsState()
    Column(Modifier.fillMaxSize().background(Dusk.navigation)) {
        PageHeader("Notifications", onBack)
        if (registration == null || status != ConnectionStatus.Connected || state.me.mustChangePassword) {
            Text("Reconnect to change notifications.", Modifier.padding(16.dp))
            return@Column
        }
        LaunchedEffect(registration) { if (!registration.working) registration.reload() }
        val settings = registration.settings
        val prefs = settings?.preferences
        val enabled = !registration.working
        LazyColumn(contentPadding = PaddingValues(16.dp), modifier = Modifier.fillMaxWidth()) {
            if (registration.working) item { LinearProgressIndicator(Modifier.fillMaxWidth()) }
            registration.failure?.let { error ->
                item {
                    Text(error, color = Dusk.danger)
                    TextButton(onClick = registration::reload, enabled = enabled) { Text("Try again") }
                }
            }
            if (settings == null || (prefs == null && registration.failure != null)) return@LazyColumn
            when {
                !settings.enabled -> item { Text("This server hasn’t set up push notifications.") }
                prefs == null || !registration.permitted -> item(key = "permission") { EnableAlerts(registration, prefs) }
                else -> {
                    item {
                        SectionTitle("On this device")
                        AlertSwitch("Direct and group messages", prefs.directMessages, enabled) {
                            registration.update(prefs.copy(directMessages = it))
                        }
                        ModePicker("Text channel default", prefs.defaultText, enabled, inherit = false) {
                            if (it != null) registration.update(prefs.copy(defaultText = it))
                        }
                    }
                    val text = state.channels.filter {
                        it.kind == ChannelKind.TEXT && it.id in settings.eligibleTextChannelIds
                    }
                    if (text.isNotEmpty()) item { SectionTitle("Text channels") }
                    items(text, key = { it.id }) { channel ->
                        val mode = prefs.textOverrides.find { it.channelId == channel.id }?.mode
                        ModePicker(channel.name, mode, enabled, inherit = true) { selection ->
                            val overrides = prefs.textOverrides.filterNot { it.channelId == channel.id }
                            registration.update(prefs.copy(textOverrides = if (selection == null) overrides
                                else overrides + TextAlertOverride(channel.id, selection)))
                        }
                    }
                    val voice = state.channels.filter {
                        it.kind == ChannelKind.VOICE && it.id in settings.eligibleVoiceChannelIds && registration.canJoin(it.id)
                    }
                    item {
                        SectionTitle("Voice channels")
                        Text(
                            if (voice.isEmpty()) "There are no voice channels you can join."
                            else "Get an alert when someone starts a call. Tap it to open the channel without joining.",
                            style = MaterialTheme.typography.bodyMedium, color = Dusk.secondary,
                        )
                    }
                    items(voice, key = { it.id }) { channel ->
                        val ids = prefs.voiceChannelIds
                        AlertSwitch(channel.name, channel.id in ids, enabled) { selected ->
                            registration.update(prefs.copy(voiceChannelIds = if (selected) ids + channel.id else ids - channel.id))
                        }
                    }
                }
            }
            if (prefs != null) item {
                TextButton(
                    onClick = { registration.update(null) }, enabled = enabled,
                    colors = ButtonDefaults.textButtonColors(contentColor = Dusk.danger),
                ) {
                    Text(if (registration.permitted) "Turn off notifications" else "Clear saved notification choices")
                }
            }
        }
    }
}

@Composable
private fun EnableAlerts(registration: Registration, prefs: PushPreferences?) {
    val context = LocalContext.current
    val defaults = prefs ?: PushPreferences(true, TextAlertMode.MENTIONS, emptyList(), emptyList())
    var asked by remember { mutableStateOf(Push.local.getBoolean("askedPermission", false)) }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        asked = true
        Push.local.edit().putBoolean("askedPermission", true).apply()
        if (granted) registration.update(defaults) else registration.reload()
    }
    val denied = !registration.permitted && (asked || Push.manager.areNotificationsEnabled() || prefs != null)
    SectionTitle(if (denied) "Notifications off" else "On this device")
    Text(when {
        prefs != null -> "Allow notifications in Android settings to resume alerts with your saved choices."
        denied -> "Allow notifications in Android settings, then turn them on here."
        else -> "Get direct and group messages and @mentions. You can change these choices and add voice alerts after you turn notifications on."
    })
    Spacer(Modifier.height(12.dp))
    Button(
        enabled = !registration.working && registration.failure == null,
        onClick = {
            when {
                denied -> context.startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                    .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName))
                Push.permitted() -> registration.update(defaults)
                else -> permission.launch(Manifest.permission.POST_NOTIFICATIONS)
            }
        },
    ) { Text(if (denied) "Open Android settings" else "Enable notifications") }
}

@Composable
private fun SectionTitle(title: String) {
    Text(title, Modifier.padding(top = 16.dp, bottom = 8.dp), color = Dusk.heading,
        style = MaterialTheme.typography.titleMedium)
}

@Composable
private fun AlertSwitch(title: String, on: Boolean, enabled: Boolean, change: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).toggleable(on, enabled, Role.Switch, onValueChange = change),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, Modifier.weight(1f).padding(end = 12.dp))
        Switch(checked = on, onCheckedChange = null, enabled = enabled)
    }
}

private fun TextAlertMode?.label() = when (this) {
    null -> "Default"
    TextAlertMode.ALL -> "All messages"
    TextAlertMode.MENTIONS -> "Mentions only"
    TextAlertMode.OFF -> "Off"
}

@Composable
private fun ModePicker(title: String, mode: TextAlertMode?, enabled: Boolean, inherit: Boolean,
                       change: (TextAlertMode?) -> Unit) {
    var expanded by remember { mutableStateOf(false) }
    FlowRow(
        Modifier.fillMaxWidth().heightIn(min = 52.dp).clickable(enabled, role = Role.Button) { expanded = true }
            .padding(vertical = 8.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalArrangement = Arrangement.Center,
        itemVerticalAlignment = Alignment.CenterVertically,
    ) {
        Text(title, Modifier.padding(end = 12.dp))
        Box {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(mode.label(), Modifier.weight(1f, fill = false), color = if (mode == null) Dusk.secondary else Dusk.accent)
                Icon(Icons.Default.ArrowDropDown, contentDescription = null, tint = Dusk.secondary)
            }
            DropdownMenu(expanded = expanded, onDismissRequest = { expanded = false }) {
                val modes = if (inherit) listOf(null) + TextAlertMode.entries else TextAlertMode.entries
                modes.forEach { option ->
                    DropdownMenuItem(
                        text = { Text(if (option == null) "Use default" else option.label()) },
                        onClick = {
                            expanded = false
                            if (option != mode) change(option)
                        },
                    )
                }
            }
        }
    }
}
