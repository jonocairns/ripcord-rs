package nz.ripcord

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Logout
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.retain.retain
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.launch
import uniffi.ripcord.ClientState
import uniffi.ripcord.RipcordException
import uniffi.ripcord.trustNotice

@Composable
internal fun HomeSettings(
    session: Session,
    state: ClientState,
    reconnecting: Boolean,
    onPassword: () -> Unit,
    onTwoFactor: () -> Unit,
    onNotifications: () -> Unit,
    onAbout: () -> Unit,
) {
    val preferences = LocalContext.current.getSharedPreferences("ripcord", Context.MODE_PRIVATE)
    var sound by remember { mutableStateOf(preferences.getBoolean("soundEffects", true)) }
    val member = state.members.firstOrNull { it.id == state.me.id }
    var confirming by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf(false) }
    var failure by remember { mutableStateOf<String?>(null) }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(vertical = 16.dp)) {
        Row(Modifier.padding(horizontal = 20.dp), verticalAlignment = Alignment.CenterVertically) {
            val name = member?.name ?: state.me.identity
            MemberAvatar(name, state.me.id, member?.avatar?.let(session::url), size = 52.dp)
            Column(Modifier.padding(start = 16.dp)) {
                Text(name, style = MaterialTheme.typography.titleLarge, color = Dusk.heading)
                Text(if (reconnecting) "Reconnecting…" else "Online",
                    style = MaterialTheme.typography.bodyMedium,
                    color = if (reconnecting) Dusk.away else Dusk.online)
            }
        }
        SettingsHeading("Connected server")
        SelectionContainer(Modifier.padding(horizontal = 20.dp)) { Text(session.serverUrl) }
        Text(remember { trustNotice() }, Modifier.padding(horizontal = 20.dp, vertical = 4.dp),
            style = MaterialTheme.typography.bodyMedium, color = Dusk.secondary)

        SettingsHeading("On this device")
        Row(Modifier.fillMaxWidth().toggleable(sound, role = Role.Switch) {
            sound = it
            preferences.edit().putBoolean("soundEffects", it).apply()
        }.padding(horizontal = 20.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f).padding(end = 12.dp)) {
                Text("Sound effects")
                Text("Play in-app sounds, including during calls. Notification settings stay the same.",
                    style = MaterialTheme.typography.bodyMedium, color = Dusk.secondary)
            }
            Switch(checked = sound, onCheckedChange = null)
        }

        SettingsHeading("Account")
        SettingsAction("Change password", Icons.Outlined.Lock, onClick = onPassword)
        SettingsAction("Two-factor sign-in", Icons.Outlined.Security,
            detail = if (state.me.totpEnabled) "On" else "Off", onClick = onTwoFactor)
        if (BuildConfig.FCM_ENABLED) {
            SettingsAction("Notifications", Icons.Outlined.Notifications, onClick = onNotifications)
        }
        state.me.resetNotices.forEach { Text(it, Modifier.padding(horizontal = 20.dp, vertical = 8.dp)) }

        SettingsHeading("Sessions")
        SettingsAction("Sign out on this device", Icons.AutoMirrored.Outlined.Logout,
            destructive = true, enabled = !busy, onClick = session::signOut)
        SettingsAction("Sign out everywhere", Icons.Outlined.Devices, destructive = true, enabled = !busy) {
            confirming = true
        }
        if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
        failure?.let { Text(it, Modifier.padding(horizontal = 20.dp), color = Dusk.danger) }
        HorizontalDivider(Modifier.padding(vertical = 16.dp), color = Dusk.rule)
        SettingsAction("About Ripcord", onClick = onAbout)
    }
    if (confirming) {
        AlertDialog(
            onDismissRequest = { confirming = false },
            title = { Text("Sign out everywhere?") },
            text = { Text("This ends your calls and signs you out of this server on every device. Your account and messages stay here.") },
            dismissButton = { TextButton({ confirming = false }) { Text("Cancel") } },
            confirmButton = {
                TextButton({
                    confirming = false
                    busy = true
                    failure = null
                    session.scope.launch {
                        try {
                            session.client.signOutEverywhere()
                            session.signOut()
                        } catch (error: RipcordException) {
                            failure = errorMessage(error)
                            busy = false
                        }
                    }
                }) { Text("Sign out on all devices", color = Dusk.danger) }
            },
        )
    }
}

@Composable
private fun SettingsHeading(text: String) {
    Text(text, Modifier.padding(start = 20.dp, top = 24.dp, bottom = 6.dp).semantics { heading() },
        color = Dusk.accent, style = MaterialTheme.typography.titleSmall)
}

@Composable
internal fun SettingsAction(
    label: String,
    icon: ImageVector? = null,
    detail: String? = null,
    destructive: Boolean = false,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    val color = when {
        !enabled -> Dusk.secondary
        destructive -> Dusk.danger
        else -> Dusk.body
    }
    Row(Modifier.fillMaxWidth().clickable(enabled = enabled, role = Role.Button, onClick = onClick)
        .heightIn(min = 54.dp).padding(horizontal = 20.dp, vertical = 8.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(16.dp)) {
        if (icon != null) Icon(icon, null, tint = color) else RipcordMark(Modifier.size(24.dp))
        Text(label, Modifier.weight(1f), color = color)
        if (detail != null) Text(detail, color = Dusk.secondary)
    }
}

@Composable
internal fun AboutScreen(onBack: () -> Unit) {
    val uri = LocalUriHandler.current
    val repository = "https://github.com/jonocairns/ripcord-rs"
    var failed by remember { mutableStateOf(false) }
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        PageHeader("About", onBack)
        Column(Modifier.widthIn(max = 520.dp).verticalScroll(rememberScrollState()).padding(20.dp),
            horizontalAlignment = Alignment.CenterHorizontally) {
            RipcordMark(Modifier.size(88.dp))
            Text("Ripcord", style = MaterialTheme.typography.headlineMedium, color = Dusk.heading)
            Text("Version ${BuildConfig.VERSION_NAME}", color = Dusk.secondary)
            Text("A self-hosted chat app with voice, video and screen share.", Modifier.padding(24.dp),
                textAlign = TextAlign.Center)
            for ((label, path) in listOf("Source code" to "", "Run your own server" to "/blob/main/docs/self-hosting.md",
                "Report a problem" to "/issues", "MIT License" to "/blob/main/LICENSE")) {
                SettingsAction(label, Icons.AutoMirrored.Outlined.OpenInNew) {
                    try {
                        uri.openUri(repository + path)
                    } catch (_: IllegalArgumentException) {
                        failed = true
                    }
                }
            }
            Text(if (failed) "No browser available." else "Links open on GitHub.",
                color = if (failed) Dusk.danger else Dusk.secondary, style = MaterialTheme.typography.bodyMedium)
        }
    }
}

@Composable
internal fun ChangePasswordScreen(session: Session, forced: Boolean, onDone: () -> Unit) {
    val state by session.state.collectAsStateWithLifecycle()
    // Never put passwords in saved instance state.
    var current by retain(session) { mutableStateOf("") }
    var password by retain(session) { mutableStateOf("") }
    var confirm by retain(session) { mutableStateOf("") }
    var busy by retain(session) { mutableStateOf(false) }
    var reconnecting by retain(session) { mutableStateOf(false) }
    var failure by retain(session) { mutableStateOf<String?>(null) }
    if (reconnecting) {
        Column(Modifier.fillMaxSize().background(Dusk.navigation).safeDrawingPadding()
            .verticalScroll(rememberScrollState()).padding(24.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Text("Password changed", style = MaterialTheme.typography.headlineSmall, color = Dusk.heading)
            Text("Reconnecting…", color = Dusk.secondary)
            LinearProgressIndicator(Modifier.fillMaxWidth())
            TextButton(session::signOut, Modifier.fillMaxWidth()) { Text("Sign out", color = Dusk.danger) }
        }
        return
    }
    val mismatch = confirm.isNotEmpty() && confirm != password
    val ready = !busy && current.isNotEmpty() && validNewPassword(password) && password == confirm
    fun submit() {
        if (!ready || busy) return
        busy = true
        failure = null
        session.scope.launch {
            try {
                session.client.changePassword(current, password)
                session.voice.close()
                current = ""
                password = ""
                confirm = ""
                if (forced) reconnecting = true else onDone()
            } catch (error: RipcordException) {
                failure = errorMessage(error)
                busy = false
            }
        }
    }
    BackHandler(busy) { }
    Column(Modifier.fillMaxSize().background(Dusk.navigation)
        .then(if (forced) Modifier.safeDrawingPadding() else Modifier),
        horizontalAlignment = Alignment.CenterHorizontally) {
        if (!forced) PageHeader("Change password", { if (!busy) onDone() })
        Column(Modifier.widthIn(max = 480.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(24.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)) {
            if (forced) {
                Text("Choose a new password", style = MaterialTheme.typography.headlineSmall, color = Dusk.heading)
                state.me.resetNotices.forEach { Text(it) }
            }
            Text(if (forced) "Replace your temporary password to continue."
                else "This ends calls and signs out your other devices.", color = Dusk.secondary)
            AuthField("Current password", current, { current = it }, !busy, KeyboardType.Password)
            AuthField("New password (8–128 characters)", password, { password = it }, !busy, KeyboardType.Password)
            AuthField("Confirm new password", confirm, { confirm = it }, !busy, KeyboardType.Password, ::submit)
            if (mismatch) Text("The new passwords don’t match.", color = Dusk.danger)
            failure?.let { Text(it, color = Dusk.danger) }
            Button(::submit, Modifier.fillMaxWidth(), enabled = ready) {
                Text(if (busy) "Changing password…" else "Change password")
            }
            if (forced) TextButton(session::signOut, Modifier.fillMaxWidth(), enabled = !busy) {
                Text("Sign out", color = Dusk.danger)
            }
        }
    }
}
