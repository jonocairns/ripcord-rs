package nz.ripcord

import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeout
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.ripcord.Auth
import uniffi.ripcord.LoginMode
import uniffi.ripcord.LoginRequest
import uniffi.ripcord.LoginResponse

/** Opt in with -e session true on a signed-out emulator running scripts/e2e-android.sh. */
class SessionTest {
    @Test fun restoreRotatesTokensAndSignOutForgetsThem() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("session") == "true")
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as RipcordApplication
        val store = SessionStore(app)
        val origin = "http://127.0.0.1:4991"
        check(normalizedServer(origin) == origin) { "Build with -PtestLoopback=true" }
        runBlocking {
            withTimeout(15_000) {
                check(app.session.value == null && store.load() == null) { "Use a signed-out emulator" }
                val identity = "restore-${UUID.randomUUID().toString().take(8)}"
                val tokens = Auth(origin).use { auth ->
                    val result = auth.login(LoginRequest(identity, UUID.randomUUID().toString(),
                        mode = LoginMode.REGISTER, displayName = "Restore")) as LoginResponse.Ok
                    result.v1
                }
                // Only the refresh token still works. The server accepts it exactly once.
                store.save(SavedSession(origin, tokens.copy(token = "expired")))
                // The process already exists (as for a data-only push). Only opening
                // the activity should read the saved login and start a connection.
                ActivityScenario.launch(MainActivity::class.java).use {
                    while (app.manager.connecting) delay(50)
                    val active = checkNotNull(app.session.value) { "Could not restore the session" }
                    try {
                        check(active.state.value.me.identity == identity)
                        val fresh = active.client.tokens()
                        check(fresh.refreshToken != tokens.refreshToken)
                        check(store.load() == SavedSession(origin, fresh))
                    } finally {
                        withContext(Dispatchers.Main) { active.signOut() }
                        while (app.session.value != null || app.manager.connecting) delay(50)
                    }
                }
                check(store.load() == null)
            }
        }
    }
}
