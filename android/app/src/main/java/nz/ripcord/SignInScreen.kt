package nz.ripcord

import android.Manifest.permission.ACCESS_LOCAL_NETWORK
import android.content.Intent
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import androidx.lifecycle.compose.LifecycleResumeEffect
import kotlinx.coroutines.delay
import uniffi.ripcord.Auth
import uniffi.ripcord.trustNotice

@Composable
fun SignInScreen(manager: SessionManager) {
    val problem = manager.offline
    val connecting = manager.connecting
    val restoring = connecting || problem != null
    Box(
        Modifier.fillMaxSize().background(Dusk.navigation).safeDrawingPadding().imePadding(),
        contentAlignment = if (restoring) Alignment.Center else Alignment.TopCenter
    ) {
        key(restoring, manager.form.verifying) {
            Column(
                Modifier.widthIn(max = 480.dp).fillMaxWidth().verticalScroll(rememberScrollState()).padding(24.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp),
                horizontalAlignment = if (restoring) Alignment.CenterHorizontally else Alignment.Start
            ) {
                if (restoring) {
                    RipcordMark()
                    if (problem == null) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                            Text("Connecting…", color = Dusk.secondary)
                        }
                    } else {
                        Text(manager.form.address, style = MaterialTheme.typography.titleMedium)
                        if (manager.form.needsLocalAccess) {
                            LocalNetworkAccess(manager::retry)
                        } else {
                            SignInError(problem, "resumeError")
                            Button(manager::retry, Modifier.fillMaxWidth().heightIn(min = 48.dp)) { Text("Try again") }
                        }
                        TextButton({ manager.signOut(null) }) { Text("Sign out", color = Dusk.danger) }
                    }
                } else {
                    SignInFields(manager.form, manager::submit)
                }
            }
        }
    }
}

@Composable
private fun LocalNetworkAccess(onGranted: () -> Unit) {
    val context = LocalContext.current
    var denied by remember { mutableStateOf(false) }
    val permission = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) onGranted() else denied = true
    }
    LifecycleResumeEffect(Unit) {
        if (context.hasLocalAccess()) onGranted()
        onPauseOrDispose { }
    }
    Text(if (denied) "Open Permissions and allow Nearby devices to reach this server."
        else "This server is on your local network. Allow Nearby devices so Ripcord can connect.",
        color = Dusk.secondary)
    Button({
        if (denied) {
            context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, "package:${context.packageName}".toUri()))
        } else if (Build.VERSION.SDK_INT >= 37) {
            permission.launch(ACCESS_LOCAL_NETWORK)
        }
    }, Modifier.fillMaxWidth().heightIn(min = 48.dp)) {
        Text(if (denied) "Open app settings" else "Allow local network access")
    }
}

@Composable
private fun SignInFields(form: SignInForm, submit: () -> Unit) {
    val focus = LocalFocusManager.current
    val send = { if (form.canSubmit) { focus.clearFocus(); submit() } }
    Row(
        Modifier.padding(top = 16.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        RipcordMark(Modifier.width(42.dp))
        Text("Ripcord", Modifier.semantics { heading() }, style = MaterialTheme.typography.headlineLarge,
            fontWeight = FontWeight.Bold, color = Dusk.heading)
    }
    if (form.verifying) {
        VerificationFields(form, send)
    } else {
        Text(if (form.registering) "Create an account on this server." else "Sign in to catch up with your server.",
            style = MaterialTheme.typography.bodyMedium, color = Dusk.secondary)
        Credentials(form, send)
    }
    if (form.needsLocalAccess) {
        LocalNetworkAccess { form.needsLocalAccess = false }
        return
    }
    if (!form.verifying) {
        Text(remember { trustNotice() }, Modifier.testTag("trustNotice"),
            style = MaterialTheme.typography.bodySmall, color = Dusk.secondary)
    }
    form.error?.let { SignInError(it, "signInError") }
    Button(
        send, Modifier.fillMaxWidth().heightIn(min = 48.dp).testTag("signIn"), enabled = form.canSubmit,
        colors = ButtonDefaults.buttonColors(disabledContainerColor = Dusk.controlHighlight, disabledContentColor = Dusk.secondary)
    ) {
        if (form.busy) {
            CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            Spacer(Modifier.width(8.dp))
        }
        Text(when {
            form.verifying -> "Verify"
            form.registering -> "Create account"
            else -> "Sign in"
        })
    }
    if (form.verifying) {
        TextButton(form::startOver, Modifier.fillMaxWidth().testTag("startOver"), enabled = !form.busy) {
            Text("Start over")
        }
    }
}

@Composable
private fun Credentials(form: SignInForm, send: () -> Unit) {
    val address = form.address
    val context = LocalContext.current
    LaunchedEffect(form, address, form.needsLocalAccess) {
        delay(400)
        if (form.busy || form.server != null || form.needsLocalAccess) return@LaunchedEffect
        val url = normalizedServer(address) ?: return@LaunchedEffect
        if (context.needsLocalAccess(url)) {
            if (form.address == address) form.needsLocalAccess = true
            return@LaunchedEffect
        }
        Auth(url).use { form.discover(it) }
    }
    val enabled = !form.busy
    AuthField("Server URL", address, form::changeServer, enabled, KeyboardType.Uri,
        placeholder = "https://your-server.example", tag = "serverURL")
    if (form.needsLocalAccess) return
    val server = form.server
    if (server?.separateRegistration == true) {
        SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth().height(IntrinsicSize.Min)) {
            listOf("Sign in", "Create account").forEachIndexed { index, title ->
                SegmentedButton(
                    modifier = Modifier.fillMaxHeight(),
                    selected = form.registering == (index == 1),
                    onClick = { form.registering = index == 1; form.error = null },
                    shape = SegmentedButtonDefaults.itemShape(index, 2), enabled = enabled,
                    label = { Text(title, textAlign = TextAlign.Center) }
                )
            }
        }
    } else if (server != null) {
        Text("This older server creates an account if it doesn’t recognise your username. Check the spelling before you continue.",
            style = MaterialTheme.typography.bodyMedium, color = Dusk.secondary)
    }
    AuthField("Username or email", form.identity, { form.identity = it }, enabled, tag = "identity")
    if (form.registering && server?.registrationName == true) {
        AuthField("Public display name", form.displayName, { form.editedName = it }, enabled, tag = "displayName")
    }
    val join = server?.hasPassword == true
    val invite = form.registering || server?.separateRegistration == false
    AuthField(if (form.registering) "Password (8–128 characters)" else "Password",
        form.password, { form.password = it }, enabled, KeyboardType.Password,
        onSubmit = if (join || invite) null else send, tag = "password")
    if (join) {
        AuthField("Server join password", form.joinPassword, { form.joinPassword = it }, enabled,
            KeyboardType.Password, onSubmit = if (invite) null else send, tag = "joinPassword")
    }
    if (invite) {
        val required = form.registering && server?.allowNewUsers == false
        AuthField(if (required) "Invite code (required)" else "Invite code (optional)",
            form.invite, { form.invite = it }, enabled, onSubmit = send, tag = "invite")
    }
}

@Composable
private fun VerificationFields(form: SignInForm, send: () -> Unit) {
    BackHandler(enabled = !form.busy, onBack = form::startOver)
    Text(form.address, style = MaterialTheme.typography.titleMedium)
    Text(if (form.recovery) "Enter a recovery code for ${form.identity}."
        else "Enter the code from your authenticator app for ${form.identity}.", color = Dusk.secondary)
    AuthField(if (form.recovery) "Recovery code" else "Two-factor code", form.code, { form.code = it },
        !form.busy, if (form.recovery) KeyboardType.Ascii else KeyboardType.Number,
        onSubmit = send, tag = "code")
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).testTag("useRecoveryCode")
            .toggleable(form.recovery, enabled = !form.busy, role = Role.Checkbox) {
                form.recovery = it
                form.code = ""
                form.error = null
            },
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Checkbox(form.recovery, onCheckedChange = null, enabled = !form.busy)
        Text("Use a recovery code")
    }
}

@Composable
private fun SignInError(message: String, tag: String) {
    Text(message, Modifier.fillMaxWidth().testTag(tag).semantics { liveRegion = LiveRegionMode.Polite }
        .background(Dusk.dangerSurface, MaterialTheme.shapes.medium).padding(12.dp),
        color = Dusk.danger, style = MaterialTheme.typography.bodyMedium)
}

@Composable
fun AuthField(
    label: String,
    value: String,
    onValueChange: (String) -> Unit,
    enabled: Boolean = true,
    keyboard: KeyboardType = KeyboardType.Text,
    onSubmit: (() -> Unit)? = null,
    placeholder: String? = null,
    tag: String = label
) {
    OutlinedTextField(
        value, onValueChange, Modifier.fillMaxWidth().testTag(tag), enabled = enabled,
        label = { Text(label) }, placeholder = placeholder?.let { { Text(it) } },
        singleLine = keyboard != KeyboardType.Uri, maxLines = if (keyboard == KeyboardType.Uri) 3 else 1,
        visualTransformation = if (keyboard == KeyboardType.Password) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = KeyboardOptions(
            autoCorrectEnabled = false, keyboardType = keyboard,
            imeAction = if (onSubmit == null) ImeAction.Next else ImeAction.Go
        ),
        keyboardActions = KeyboardActions(onGo = { onSubmit?.invoke() }),
        shape = MaterialTheme.shapes.medium
    )
}
