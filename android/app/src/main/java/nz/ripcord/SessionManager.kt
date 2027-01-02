package nz.ripcord

import android.app.Application
import android.util.Log
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.ripcord.Auth
import uniffi.ripcord.ConnectOutcome
import uniffi.ripcord.RipcordException

/** One owner across activity recreations. Only Main changes the session; disk
 * operations run in order so a final token write can never undo sign-out. */
class SessionManager(private val application: Application) {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private val disk = Dispatchers.IO.limitedParallelism(1)
    private val store = SessionStore(application)
    private val preferences by lazy { application.getSharedPreferences("login", Application.MODE_PRIVATE) }
    private val active = MutableStateFlow<Session?>(null)
    val session: StateFlow<Session?> = active
    internal var form by mutableStateOf(SignInForm())
        private set
    internal var connecting by mutableStateOf(true)
        private set
    internal var offline by mutableStateOf<String?>(null)
        private set
    private var started = false
    private var ending = false
    private var followUp: Job? = null
    private var saved: SavedSession? = null
    private var persisted: SavedSession? = null

    fun resume() {
        if (started) return
        started = true
        scope.launch {
            val record = withContext(disk) {
                runCatching { store.load() }.getOrElse {
                    Log.w("Session", "Could not read the saved session")
                    runCatching { store.clear() }
                    null
                }
            }
            if (record == null) {
                runCatching { clearNotifications() }
                val last = withContext(disk) { preferences.getString("serverUrl", null) }
                form = SignInForm(last?.let(::normalizedServer).orEmpty())
                connecting = false
                return@launch
            }
            val url = normalizedServer(record.serverUrl)
            if (url == null) {
                form = SignInForm(record.serverUrl)
                forget(ADDRESS_ERROR)
                return@launch
            }
            form = SignInForm(url)
            persisted = record
            connect(record.copy(serverUrl = url))
        }
    }

    fun retry() {
        val record = saved ?: return
        if (offline == null || ending) return
        followUp?.cancel()
        scope.launch { connect(record) }
    }

    internal fun submit() {
        val draft = form
        if (!draft.canSubmit || connecting || offline != null || active.value != null) return
        val url = normalizedServer(draft.address)
        if (url == null) {
            draft.error = ADDRESS_ERROR
            return
        }
        draft.busy = true
        draft.error = null
        scope.launch {
            val tokens = try {
                draft.needsLocalAccess = application.needsLocalAccess(url)
                if (draft.needsLocalAccess) return@launch
                Auth(url).use { draft.authenticate(it) }
            } catch (e: RipcordException) {
                draft.error = errorMessage(e)
                null
            } finally {
                draft.busy = false
            } ?: return@launch
            form = SignInForm(url, draft.identity.trim())
            connecting = true
            val record = SavedSession(url, tokens)
            save(record)
            preferences.edit().putString("serverUrl", url).apply()
            connect(record)
        }
    }

    private suspend fun connect(record: SavedSession, retryNetwork: Boolean = true) {
        connecting = true
        offline = null
        form.needsLocalAccess = application.needsLocalAccess(record.serverUrl)
        if (form.needsLocalAccess) {
            saved = record
            offline = "This server is on your local network."
            connecting = false
            return
        }
        val listener = SessionListener()
        val result = Auth(record.serverUrl).use { it.connect(record.tokens, listener) }
        when (result) {
            is ConnectOutcome.Connected -> {
                save(record.copy(tokens = result.client.tokens()))
                val current = Session(application, result.client, record.serverUrl, listener, this)
                active.value = current
                current.observe()
            }
            is ConnectOutcome.Failed -> {
                val error = result.error
                if (error is RipcordException.Closed && error.code?.toInt() in listOf(4001, 4003)) {
                    forget(errorMessage(error))
                    return
                }
                // Even a failed connection may have spent the single-use refresh token.
                val latest = record.copy(tokens = result.tokens)
                save(latest)
                offline = errorMessage(error)
                if (retryNetwork && error is RipcordException.Network) {
                    followUp = scope.launch {
                        delay(3_000)
                        connect(latest, retryNetwork = false)
                    }
                }
            }
        }
        connecting = false
    }

    internal suspend fun save(record: SavedSession) {
        saved = record
        if (record == persisted) return
        val written = withContext(disk) { runCatching { store.save(record) }.isSuccess }
        if (written) persisted = record else Log.w("Session", "Could not save the session")
    }

    internal fun signOut(current: Session?, reason: RipcordException.Closed? = null) {
        if (ending || current !== active.value || (current == null && offline == null)) return
        ending = true
        followUp?.cancel()
        scope.launch {
            if (current != null) {
                val left = reason == null && runCatching {
                    withTimeoutOrNull(1_500) { current.voice.leaveForSignOut() }
                }.getOrNull() != null
                if (!left) runCatching { current.voice.close() }
                runCatching { withTimeoutOrNull(1_500) { unregisterNotifications(current) } }
                current.scope.cancel()
                // Freeze the pair before revoking it. UniFFI's close() would also
                // destroy the snapshot still held by outgoing Compose screens.
                current.client.disconnect()
                form = SignInForm(current.serverUrl, current.state.value.me.identity)
            }
            val record = if (current == null) saved else SavedSession(current.serverUrl, current.client.tokens())
            forget(reason?.let(::errorMessage))
            ending = false
            if (record != null && reason == null) {
                // Best effort. A dead server must not keep the user signed in.
                runCatching { Auth(record.serverUrl).use { it.logout(record.tokens.refreshToken) } }
            }
        }
    }

    private suspend fun forget(reason: String?) {
        saved = null
        persisted = null
        offline = null
        connecting = true
        if (active.value == null) runCatching { clearNotifications() }
        active.value = null
        withContext(disk) {
            runCatching { store.clear() }.onFailure { Log.w("Session", "Could not clear the saved session") }
        }
        form.error = reason
        connecting = false
    }
}
