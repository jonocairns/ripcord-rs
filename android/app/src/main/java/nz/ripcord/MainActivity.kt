package nz.ripcord

import android.app.Application
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import uniffi.ripcord.AndroidVerifier

class RipcordApplication : Application() {
    val manager by lazy { SessionManager(this) }
    val session get() = manager.session

    override fun onCreate() {
        super.onCreate()
        AndroidVerifier.init(this)
        startNotifications()
    }
}

class MainActivity : ComponentActivity() {
    private val app get() = application as RipcordApplication

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // A data-only push can start the process without opening Ripcord.
        app.manager.resume()
        if (savedInstanceState == null) openNotification(intent)
        setContent {
            val session by app.session.collectAsStateWithLifecycle()
            RipcordTheme {
                NotificationEffects(session)
                val active = session
                key(active) {
                    if (active == null) {
                        SignInScreen(app.manager)
                    } else {
                        LifecycleResumeEffect(active) {
                            active.foreground.value = true
                            onPauseOrDispose { active.foreground.value = false }
                        }
                        val state by active.state.collectAsStateWithLifecycle()
                        if (state.me.mustChangePassword) {
                            // Only the server's updated snapshot can dismiss this gate.
                            ChangePasswordScreen(active, forced = true, onDone = {})
                        } else {
                            SignedInRoot(active)
                        }
                    }
                }
            }
        }
    }

    override fun onStart() {
        super.onStart()
        app.manager.retry()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        openNotification(intent)
    }

    private fun openNotification(intent: Intent) {
        if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
        handleNotification(intent)
        // The launcher is exported. A call tap can only reopen this device's active call.
        val active = app.session.value ?: return
        val channel = active.voice.channelId.value ?: return
        if (intent.getLongExtra("channelId", 0L) == channel) active.openChannel(channel)
    }
}
