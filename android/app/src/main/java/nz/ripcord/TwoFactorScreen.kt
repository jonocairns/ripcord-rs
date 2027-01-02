package nz.ripcord

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.os.PersistableBundle
import android.view.WindowManager.LayoutParams.FLAG_SECURE
import androidx.activity.compose.BackHandler
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.CreateDocument
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldState
import androidx.compose.foundation.text.input.clearText
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.retain.retain
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import com.google.zxing.BarcodeFormat
import com.google.zxing.WriterException
import com.google.zxing.common.BitMatrix
import com.google.zxing.qrcode.QRCodeWriter
import java.io.IOException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.ripcord.Member
import uniffi.ripcord.RipcordException
import uniffi.ripcord.TotpSetupOutput

private const val SIGN_OUT_WARNING = "Changing two-factor sign-in ends calls on other devices and signs them out."

// Retain in memory through rotation, never in saved instance state. The session owns the
// request so a configuration change can't lose the response to a one-time code rotation.
private sealed interface TwoFactorStage {
    object Credentials : TwoFactorStage
    class Verify(val setup: TotpSetupOutput) : TwoFactorStage
    class Recovery(val codes: List<String>, val replacement: Boolean) : TwoFactorStage
    object Disabled : TwoFactorStage
}

@Composable
fun TwoFactorScreen(session: Session, onBack: () -> Unit) {
    val state by session.state.collectAsState()
    val action = retain(session) { MemberActionState(session.scope) }
    var stage by retain(session) { mutableStateOf<TwoFactorStage>(TwoFactorStage.Credentials) }
    var password by remember { mutableStateOf("") }
    val codeField = remember { TextFieldState() }
    val code = codeField.text.toString().trim()
    val focus = LocalFocusManager.current
    val setup = (stage as? TwoFactorStage.Verify)?.setup
    val recovery = stage as? TwoFactorStage.Recovery
    val locked = action.busy || recovery != null
    val step = when {
        recovery != null -> 3
        setup != null -> 2
        else -> 1
    }
    BackHandler(enabled = locked) {}
    if (stage == TwoFactorStage.Disabled) {
        LaunchedEffect(Unit) { onBack() }
        return
    }
    if (setup != null || recovery != null) {
        val window = LocalActivity.current?.window
        DisposableEffect(window) {
            val secure = window != null && window.attributes.flags and FLAG_SECURE != 0
            window?.addFlags(FLAG_SECURE)
            onDispose { if (!secure) window?.clearFlags(FLAG_SECURE) }
        }
    }

    fun run(change: suspend () -> TwoFactorStage) {
        focus.clearFocus()
        action.run {
            try {
                stage = change()
                password = ""
                codeField.clearText()
            } catch (e: RipcordException.Api) {
                if (e.field == "setupToken") {
                    stage = TwoFactorStage.Credentials
                    codeField.clearText()
                }
                throw e
            }
        }
    }
    fun begin() {
        if (password.isNotEmpty()) run { TwoFactorStage.Verify(session.client.setupTotp(password)) }
    }
    fun confirm() {
        if (setup != null && code.isNotBlank()) run {
            session.client.confirmTotp(setup.setupToken, code)
            TwoFactorStage.Recovery(setup.recoveryCodes, replacement = false)
        }
    }

    Column(Modifier.fillMaxSize().background(Dusk.navigation), horizontalAlignment = Alignment.CenterHorizontally) {
        if (locked) {
            Text("Two-factor sign-in", Modifier.fillMaxWidth().padding(16.dp).semantics { heading() },
                color = Dusk.heading, style = MaterialTheme.typography.titleLarge)
        } else PageHeader("Two-factor sign-in", onBack)
        val scroll = rememberScrollState()
        LaunchedEffect(step) { scroll.scrollTo(0) }
        Column(Modifier.widthIn(max = 520.dp).fillMaxWidth().verticalScroll(scroll).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            if (state.me.totpEnabled && stage == TwoFactorStage.Credentials) {
                AuthField("Current password", password, { password = it }, !action.busy, KeyboardType.Password)
                AuthenticatorCode(codeField, !action.busy) { focus.clearFocus() }
                action.Feedback()
                val ready = !action.busy && password.isNotEmpty() && code.isNotBlank()
                Text("Replacing recovery codes invalidates all previous codes.", color = Dusk.secondary)
                Button(onClick = {
                    run {
                        val codes = session.client.regenerateRecoveryCodes(password, code)
                        TwoFactorStage.Recovery(codes, replacement = true)
                    }
                }, modifier = Modifier.fillMaxWidth(), enabled = ready) { Text("Replace recovery codes") }
                HorizontalDivider(color = Dusk.rule)
                Text(SIGN_OUT_WARNING, color = Dusk.body)
                TextButton(onClick = {
                    run {
                        session.client.disableTotp(password, code)
                        TwoFactorStage.Disabled
                    }
                }, enabled = ready, colors = ButtonDefaults.textButtonColors(contentColor = Dusk.danger)) {
                    Text("Turn off two-factor sign-in")
                }
            } else if (recovery?.replacement == true) {
                Text("Save your recovery codes now", style = MaterialTheme.typography.titleLarge, color = Dusk.heading)
                RecoveryCodes(session, recovery.codes, action, onBack)
            } else {
                SetupStep(1, step, "Confirm your password")
                if (step == 1) {
                    AuthField("Current password", password, { password = it }, !action.busy, KeyboardType.Password, ::begin)
                    action.Feedback()
                    Button(onClick = ::begin, enabled = !action.busy && password.isNotEmpty(), modifier = Modifier.fillMaxWidth()) {
                        Text("Continue")
                    }
                }
                SetupStep(2, step, "Add Ripcord to your authenticator")
                if (setup != null) {
                    val qr = remember(setup.uri) { authenticatorQr(setup.uri) }
                    if (qr != null) {
                        Text("Scan this QR code with your authenticator on another device.", color = Dusk.secondary)
                        Canvas(Modifier.align(Alignment.CenterHorizontally).size(240.dp).semantics {
                            contentDescription = "Authenticator QR code"
                            role = Role.Image
                        }) {
                            // Whole pixels keep module edges sharp and ZXing’s four-module quiet zone intact.
                            val side = (size.minDimension / qr.width).toInt().toFloat()
                            val inset = ((size.width - side * qr.width) / 2).toInt().toFloat()
                            drawRect(Color.White)
                            for (y in 0 until qr.height) for (x in 0 until qr.width) {
                                if (qr[x, y]) drawRect(Color.Black, Offset(inset + x * side, inset + y * side), Size(side, side))
                            }
                        }
                    }
                    Text("On this phone, copy the setup key into your authenticator or enter it manually.", color = Dusk.secondary)
                    Text(setup.secret, Modifier.testTag("authenticatorKey"), color = Dusk.body, fontFamily = FontFamily.Monospace)
                    CopySecret(session, "Copy key", setup.secret)
                    Text("Enter the six-digit code from your authenticator.", color = Dusk.secondary)
                    AuthenticatorCode(codeField, !action.busy, ::confirm)
                    action.Feedback()
                    Text(SIGN_OUT_WARNING, color = Dusk.body)
                    Button(onClick = ::confirm, enabled = !action.busy && code.isNotBlank(), modifier = Modifier.fillMaxWidth()) {
                        Text("Turn on two-factor sign-in")
                    }
                } else if (step == 1) {
                    Text("Scan a QR code or enter a setup key, then confirm with a six-digit code.", color = Dusk.secondary)
                    Text(SIGN_OUT_WARNING, color = Dusk.body)
                }
                SetupStep(3, step, "Save your recovery codes")
                if (recovery != null) RecoveryCodes(session, recovery.codes, action, onBack)
                else Text("Each code signs you in once if you lose your authenticator.", color = Dusk.secondary)
            }
        }
    }
}

internal fun authenticatorQr(uri: String): BitMatrix? {
    if (!uri.startsWith("otpauth://totp/")) return null
    return try {
        QRCodeWriter().encode(uri, BarcodeFormat.QR_CODE, 0, 0)
    } catch (_: WriterException) {
        null // A long issuer can exceed QR capacity. The manual key still works.
    }
}

@Composable
private fun SetupStep(number: Int, current: Int, title: String) {
    val active = number == current
    Row(Modifier.padding(top = if (number == 1) 0.dp else 12.dp).clearAndSetSemantics {
        heading()
        contentDescription = "Step $number of 3, $title"
        if (active) stateDescription = "Current" else if (number < current) stateDescription = "Completed"
    }, horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
        Box(Modifier.sizeIn(minWidth = 32.dp, minHeight = 32.dp)
            .background(if (active) Dusk.accent else Dusk.selected, CircleShape), contentAlignment = Alignment.Center) {
            if (number < current) Icon(Icons.Outlined.Check, null, tint = Dusk.accent)
            else Text("$number", color = if (active) Dusk.onAccent else Dusk.secondary, style = MaterialTheme.typography.titleSmall)
        }
        Text(title, style = MaterialTheme.typography.titleMedium, color = if (active) Dusk.heading else Dusk.secondary)
    }
}

@Composable
private fun AuthenticatorCode(field: TextFieldState, enabled: Boolean, submit: () -> Unit) {
    OutlinedSecureTextField(field, Modifier.fillMaxWidth().testTag("Authenticator code"), enabled = enabled,
        label = { Text("Authenticator code") },
        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.NumberPassword, imeAction = ImeAction.Done),
        onKeyboardAction = { submit() }, shape = MaterialTheme.shapes.medium)
}

@Composable
private fun RecoveryCodes(session: Session, codes: List<String>, action: MemberActionState, onDone: () -> Unit) {
    val text = codes.joinToString("\n")
    val export = rememberLauncherForActivityResult(CreateDocument("text/plain")) { uri ->
        if (uri != null) action.run {
            try {
                withContext(Dispatchers.IO) {
                    val output = session.application.contentResolver.openOutputStream(uri, "wt") ?: throw IOException()
                    output.bufferedWriter().use { it.write(text) }
                }
            } catch (e: Exception) {
                if (e !is IOException && e !is SecurityException && e !is IllegalArgumentException) throw e
                action.error = "Couldn’t save recovery codes. Try again or copy them to a secure place."
            }
        }
    }
    Text("Each code signs you in once if you lose your authenticator. You won’t see these codes again.", color = Dusk.body)
    Text(text, Modifier.testTag("recoveryCodes"), fontFamily = FontFamily.Monospace, color = Dusk.heading)
    CopySecret(session, "Copy all", text)
    OutlinedButton(enabled = !action.busy, onClick = { export.launch("Ripcord recovery codes.txt") }) { Text("Save to Files") }
    action.Feedback()
    Button(onClick = onDone, enabled = !action.busy, modifier = Modifier.fillMaxWidth()) { Text("I saved my codes") }
}

@Composable
private fun CopySecret(session: Session, label: String, text: String) {
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) { if (copied) { delay(2_000); copied = false } }
    TextButton(onClick = {
        val clipboard = session.application.getSystemService(ClipboardManager::class.java)!!
        val clip = ClipData.newPlainText("Ripcord", text)
        clip.description.extras = PersistableBundle().apply { putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true) }
        clipboard.setPrimaryClip(clip)
        copied = true
        val timestamp = clipboard.primaryClipDescription?.timestamp
        session.scope.launch {
            delay(60_000)
            if (timestamp != null && clipboard.primaryClipDescription?.timestamp == timestamp) clipboard.clearPrimaryClip()
        }
    }) {
        Icon(if (copied) Icons.Outlined.Check else Icons.Outlined.ContentCopy, null)
        Spacer(Modifier.width(8.dp))
        Text(if (copied) "Copied" else label)
    }
}

@Composable
internal fun OwnerReset(session: Session, member: Member, profile: String, totpEnabled: Boolean, onBack: () -> Unit) {
    var resetPassword by retain(member.id) { mutableStateOf(true) }
    var temporary by remember { mutableStateOf("") }
    var password by remember { mutableStateOf("") }
    var code by remember { mutableStateOf("") }
    var confirming by remember { mutableStateOf(false) }
    val action = retain(session, member.id) { MemberActionState(session.scope) }
    var finished by retain(session, member.id) { mutableStateOf(false) }
    LaunchedEffect(finished) { if (finished) onBack() }
    val label = if (resetPassword) "Reset password" else "Reset 2FA"
    val ready = !action.busy && password.isNotEmpty() && (!resetPassword || validNewPassword(temporary)) &&
        (!totpEnabled || code.isNotBlank())
    val focus = LocalFocusManager.current
    BackHandler { if (!action.busy) onBack() }
    Column(Modifier.fillMaxSize().background(Dusk.navigation)) {
        PageHeader("Account access", { if (!action.busy) onBack() })
        Column(Modifier.verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text("$profile (#${member.id})", color = Dusk.heading, style = MaterialTheme.typography.titleLarge)
            SingleChoiceSegmentedButtonRow(Modifier.fillMaxWidth()) {
                listOf("Password", "Two-factor sign-in").forEachIndexed { index, title ->
                    SegmentedButton(selected = resetPassword == (index == 0), enabled = !action.busy,
                        onClick = { resetPassword = index == 0; action.error = null },
                        shape = SegmentedButtonDefaults.itemShape(index, 2)) { Text(title) }
                }
            }
            if (resetPassword) {
                AuthField("Temporary password", temporary, { temporary = it }, !action.busy, KeyboardType.Password)
                Text("Use 8–128 characters.", color = Dusk.secondary, style = MaterialTheme.typography.bodySmall)
            }
            Text("Confirm your identity", color = Dusk.heading, style = MaterialTheme.typography.titleMedium)
            AuthField("Your password", password, { password = it }, !action.busy, KeyboardType.Password)
            if (totpEnabled) AuthField("Your authenticator or recovery code", code, { code = it }, !action.busy, KeyboardType.Password)
            action.Feedback()
            Button(onClick = { focus.clearFocus(); confirming = true }, enabled = ready,
                colors = ButtonDefaults.buttonColors(containerColor = Dusk.dangerFill, contentColor = Dusk.onDangerFill)) {
                Text(label)
            }
        }
    }
    if (confirming && ready) {
        ConfirmMemberAction("Sign out ${member.name} on all devices?",
            if (resetPassword) "They must replace the temporary password at sign-in. Their 2FA stays on if enabled."
            else "Their recovery codes will stop working. They can sign in with just their password.",
            label, { confirming = false }) {
            action.run {
                try {
                    if (resetPassword) session.client.resetUserPassword(member.id, password, code.trim(), temporary)
                    else session.client.resetUserTotp(member.id, password, code.trim())
                    finished = true
                } finally {
                    password = ""
                    code = ""
                }
            }
        }
    }
}
