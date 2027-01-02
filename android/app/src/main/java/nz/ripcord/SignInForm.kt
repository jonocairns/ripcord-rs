package nz.ripcord

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import uniffi.ripcord.Auth
import uniffi.ripcord.ErrorCode
import uniffi.ripcord.LoginMode
import uniffi.ripcord.LoginRequest
import uniffi.ripcord.LoginResponse
import uniffi.ripcord.RipcordException
import uniffi.ripcord.ServerInfo
import uniffi.ripcord.Tokens
import uniffi.ripcord.Verify2faRequest
import uniffi.ripcord.serverOrigin
import uniffi.ripcord.suggestedDisplayName

// Use the same parser for discovery, authentication and restoration. Never upgrade
// an explicit HTTP address and send its credentials to a different origin.
internal fun normalizedServer(address: String): String? = serverOrigin(address)?.takeIf {
    it.startsWith("https://") || (BuildConfig.DEBUG && it.startsWith("http://127.0.0.1:"))
}

internal const val ADDRESS_ERROR = "Enter the server’s HTTPS address without a path."

fun validNewPassword(password: String) = password.codePointCount(0, password.length) in 8..128

fun errorMessage(error: Throwable): String = when (error) {
    is RipcordException.Api -> {
        val ms = error.retryAfterMs
        if (error.code == ErrorCode.RATE_LIMITED && ms != null) {
            val seconds = (ms.coerceAtLeast(1uL) - 1uL) / 1000uL + 1uL
            "Too many attempts. Try again in $seconds s."
        } else error.detail
    }
    is RipcordException.Closed -> when (error.code?.toInt()) {
        4000 -> error.reason.ifEmpty { "You were removed from the server." }
        4001 -> if (error.reason.isEmpty()) "You are banned from this server." else "You are banned: ${error.reason}"
        4003 -> "Your session expired. Sign in again."
        else -> "The server closed the connection. Try again."
    }
    is RipcordException.Network -> "Couldn’t connect securely. Check the address, connection and server certificate."
    is RipcordException.Protocol -> if (error.detail == "Use the final HTTPS server address instead of a redirect.") {
        error.detail
    } else "This server runs a version of Ripcord this app doesn’t support."
    else -> "Something went wrong. Try again."
}

/** In memory only: no password, invite or challenge belongs in saved instance state. */
internal class SignInForm(address: String = "", identity: String = "") {
    var address by mutableStateOf(address)
        private set
    var server by mutableStateOf<ServerInfo?>(null)
        private set
    var identity by mutableStateOf(identity)
    var password by mutableStateOf("")
    var joinPassword by mutableStateOf("")
    var invite by mutableStateOf("")
    var registering by mutableStateOf(false)
    var editedName by mutableStateOf<String?>(null)
    val displayName get() = editedName ?: suggestedDisplayName(identity)
    var code by mutableStateOf("")
    var recovery by mutableStateOf(false)
    private var challenge by mutableStateOf<String?>(null)
    val verifying get() = challenge != null
    var error by mutableStateOf<String?>(null)
    var busy by mutableStateOf(false)
    var needsLocalAccess by mutableStateOf(false)

    val canSubmit get() = !busy && if (verifying) code.isNotBlank() else {
        address.isNotBlank() && identity.isNotBlank() && password.isNotEmpty() &&
            (!registering || validNewPassword(password))
    }

    fun changeServer(value: String) {
        if (busy || address == value) return
        address = value
        server = null
        needsLocalAccess = false
        registering = false
        editedName = null
        password = ""
        joinPassword = ""
        invite = ""
        startOver()
    }

    fun startOver() {
        challenge = null
        code = ""
        recovery = false
        error = null
    }

    suspend fun discover(auth: Auth) {
        if (server != null) return
        val requested = address
        val info = try {
            auth.info()
        } catch (_: RipcordException) {
            return // Retry on submit, without showing errors as the user types.
        }
        if (address == requested && server == null) server = info
    }

    suspend fun authenticate(auth: Auth): Tokens? {
        challenge?.let { return auth.verify2fa(Verify2faRequest(it, code.trim(), recovery)) }
        discover(auth)
        val info = server
        if (info == null) {
            error = "Couldn’t load the server details. Check the address and try again."
            return null
        }
        val request = loginRequest(info) ?: return null
        return when (val result = auth.login(request)) {
            is LoginResponse.Ok -> result.v1
            is LoginResponse.TwoFactorRequired -> {
                challenge = result.challengeToken
                password = ""
                null
            }
        }
    }

    internal fun loginRequest(info: ServerInfo): LoginRequest? {
        val mode = when {
            !info.separateRegistration -> null
            registering -> LoginMode.REGISTER
            else -> LoginMode.SIGN_IN
        }
        val invitation = invite.trim().takeIf { mode != LoginMode.SIGN_IN && it.isNotEmpty() }
        error = when {
            info.hasPassword && joinPassword.isEmpty() -> "This server needs its join password."
            invitation?.startsWith("rc-owner-") == true -> "Use the desktop app to create an Owner account."
            mode == LoginMode.REGISTER && !info.allowNewUsers && invitation == null -> "Enter an invite code to join this server."
            else -> null
        }
        if (error != null) return null
        return LoginRequest(
            identity = identity.trim(), password = password, invite = invitation,
            serverPassword = joinPassword.takeIf { info.hasPassword }, mode = mode,
            displayName = if (mode == LoginMode.REGISTER && info.registrationName) displayName else null
        )
    }
}
