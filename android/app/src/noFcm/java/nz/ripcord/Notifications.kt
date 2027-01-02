package nz.ripcord

import android.content.Intent
import androidx.compose.runtime.Composable
import uniffi.ripcord.ClientState

fun RipcordApplication.startNotifications() = Unit
fun MainActivity.handleNotification(intent: Intent) = Unit
suspend fun unregisterNotifications(session: Session) = Unit
fun clearNotifications() = Unit

@Composable
fun NotificationEffects(session: Session?) = Unit

@Composable
fun NotificationSettingsScreen(session: Session, state: ClientState, onBack: () -> Unit) = Unit
