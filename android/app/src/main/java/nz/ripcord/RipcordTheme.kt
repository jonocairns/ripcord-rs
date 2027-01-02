package nz.ripcord

import android.app.UiModeManager
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.ReadOnlyComposable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import kotlin.math.abs

private val LocalDusk = staticCompositionLocalOf { DuskPalette(dark = true, highContrast = false) }

val Dusk: DuskPalette
    @Composable @ReadOnlyComposable get() = LocalDusk.current

/** Dusk Quiet, in the same order as RipcordTheme.swift. */
class DuskPalette(val dark: Boolean, val highContrast: Boolean) {
    private fun adaptive(light: Int, dark: Int, highLight: Int, highDark: Int): Color {
        val rgb = when {
            highContrast -> if (this.dark) highDark else highLight
            else -> if (this.dark) dark else light
        }
        return Color(rgb or 0xFF000000.toInt())
    }

    val navigation = adaptive(0xEDECF3, 0x1D1E25, 0xF2F1F7, 0x08090D)
    val chat = adaptive(0xFAF9FD, 0x25262E, 0xFFFFFF, 0x111217)
    val raised = adaptive(0xF0EFF6, 0x30313B, 0xF6F5FA, 0x1B1C23)
    val selected = adaptive(0xE5E4EE, 0x373841, 0xEFEEF6, 0x21222B)
    val controlHighlight = adaptive(0xDFDEE9, 0x43444E, 0xEBEAF4, 0x272832)
    val homeStart = adaptive(0xE0DCF0, 0x302C4D, 0xEFEBFA, 0x1B1832)
    val homeEnd = adaptive(0xCFC5EC, 0x47396D, 0xDDD5F3, 0x302550)
    val duskMultiply = Color(0xFF8676B8)
    val duskShade = Color(0xFF241C48)
    val headerAction = adaptive(0xE7E4F0, 0x61577E, 0xFFFFFF, 0x3F3457)
    val dock = adaptive(0xFFFFFF, 0x30313B, 0xFFFFFF, 0x1B1C23)

    val body = adaptive(0x292932, 0xE1E1EA, 0x15151B, 0xFFFFFF)
    val secondary = adaptive(0x565664, 0xB0B1C0, 0x393946, 0xD1D2DF)
    val heading = adaptive(0x1D1E25, 0xF4F4F7, 0x08090D, 0xFFFFFF)
    val accent = adaptive(0x562DAA, 0xBAABFF, 0x35117C, 0xD7CEFF)
    val onAccent = adaptive(0xFFFFFF, 0x1D1E25, 0xFFFFFF, 0x08090D)
    val focus = accent

    private val overlay = if (dark) Color.White else Color.Black
    val rule = overlay.copy(alpha = 18f / 255)
    val controlBorder = overlay.copy(alpha = 32f / 255)
    val border = adaptive(0x6D6B79, 0x9698AB, 0x4A475D, 0xA8AABC)

    val badge = adaptive(0xC4324E, 0xC4324E, 0x991932, 0x991932)
    val onBadge = Color.White
    val danger = adaptive(0xA31F38, 0xFFA0AE, 0x770923, 0xFFC0CB)
    val dangerSurface = adaptive(0xFCE9ED, 0x492A35, 0xFFF2F5, 0x35121D)
    val dangerFill = adaptive(0xCC364C, 0xCC364C, 0x991932, 0x991932)
    val onDangerFill = Color.White

    val mention = adaptive(0x421887, 0xD4CAFF, 0x250651, 0xEEEAFF)
    val mentionRow = mention.copy(alpha = 0.05f)
    val mentionTag = mention.copy(alpha = 0.14f)
    val reaction = accent
    val reactionFill = reaction.copy(alpha = 0.14f)
    val reactionBorder = reaction.copy(alpha = 0.72f)

    val online = adaptive(0x146141, 0x50CA92, 0x00462C, 0x86EBBA)
    val away = adaptive(0x804600, 0xF3C474, 0x603000, 0xFFDA94)
    val speaking = online
    val silenced = adaptive(0x9E2439, 0xFF8B91, 0x770923, 0xFFABB5)
    val liveScreen = mention
    val liveBadge = liveScreen.copy(alpha = 0.15f)
    val stage = Color(0xFF0C0C10)
    val mediaBackdrop = Color.Black
    val mediaScrim = mediaBackdrop.copy(alpha = 0.8f)
    val mediaInk = Color.White

    val avatarInk = if (highContrast) Color.White else Color(0xFFF4F4F7)
    val avatars = listOf(
        Color(0xFF804459), Color(0xFF8C4939), Color(0xFF306A60), Color(0xFF295181),
        Color(0xFF67508D), Color(0xFF883967), Color(0xFF50519A), Color(0xFF24616B),
    )

    fun avatarColor(userId: Long) = avatars[abs((userId % avatars.size).toInt())]

    val scheme = (if (dark) darkColorScheme() else lightColorScheme()).copy(
        primary = accent, onPrimary = onAccent, primaryContainer = selected, onPrimaryContainer = accent,
        secondary = accent, onSecondary = onAccent, secondaryContainer = selected, onSecondaryContainer = accent,
        tertiary = mention, onTertiary = onAccent, tertiaryContainer = selected, onTertiaryContainer = mention,
        error = danger, onError = onAccent, errorContainer = dangerSurface, onErrorContainer = danger,
        background = chat, onBackground = body, surface = chat, onSurface = body,
        surfaceVariant = raised, onSurfaceVariant = secondary, surfaceTint = Color.Transparent,
        surfaceContainerLowest = navigation, surfaceContainerLow = chat, surfaceContainer = raised,
        surfaceContainerHigh = raised, surfaceContainerHighest = selected,
        surfaceBright = if (dark) controlHighlight else chat, surfaceDim = if (dark) navigation else controlHighlight,
        outline = border, outlineVariant = rule, scrim = mediaBackdrop,
        inverseSurface = heading, inverseOnSurface = navigation, inversePrimary = onAccent,
    )
}

@Composable
fun RipcordTheme(content: @Composable () -> Unit) {
    val context = LocalContext.current
    val manager = remember(context) { context.getSystemService(UiModeManager::class.java)!! }
    var highContrast by remember(manager) { mutableStateOf(manager.contrast > 0f) }
    DisposableEffect(manager) {
        val listener = UiModeManager.ContrastChangeListener { highContrast = it > 0f }
        manager.addContrastChangeListener(context.mainExecutor, listener)
        onDispose { manager.removeContrastChangeListener(listener) }
    }
    DuskTheme(isSystemInDarkTheme(), highContrast, content)
}

@Composable
internal fun DuskTheme(dark: Boolean, highContrast: Boolean, content: @Composable () -> Unit) {
    val palette = remember(dark, highContrast) { DuskPalette(dark, highContrast) }
    CompositionLocalProvider(LocalDusk provides palette, LocalContentColor provides palette.body) {
        MaterialTheme(colorScheme = palette.scheme, content = content)
    }
}
