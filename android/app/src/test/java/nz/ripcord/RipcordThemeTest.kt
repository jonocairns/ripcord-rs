package nz.ripcord

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.compositeOver
import androidx.compose.ui.graphics.luminance
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class RipcordThemeTest {
    private val palettes = listOf(false, true).flatMap { dark ->
        listOf(DuskPalette(dark, false), DuskPalette(dark, true))
    }

    @Test
    fun textAndControlsRemainLegibleInAllAppearances() {
        for (p in palettes) {
            fun check(ink: Color, surface: Color, icon: Boolean = false) {
                val a = ink.compositeOver(surface).luminance()
                val b = surface.luminance()
                val ratio = (maxOf(a, b) + 0.05f) / (minOf(a, b) + 0.05f)
                val minimum = if (p.highContrast) {
                    if (icon) 4.5f else 7f
                } else if (icon) 3f else 4.5f
                assertTrue("$ink on $surface: $ratio < $minimum", ratio >= minimum)
            }

            for (surface in listOf(p.navigation, p.chat, p.raised, p.selected, p.controlHighlight, p.dock)) {
                for (ink in listOf(p.heading, p.body, p.secondary, p.accent, p.online, p.away, p.danger)) {
                    check(ink, surface)
                }
                check(p.liveScreen, p.liveBadge.compositeOver(surface))
                check(p.silenced, surface, icon = true)
                check(p.border, surface, icon = true)
            }
            for (surface in listOf(p.chat, p.mentionRow.compositeOver(p.chat))) {
                check(p.secondary, surface)
                check(p.mention, p.mentionTag.compositeOver(surface))
                val chip = p.reactionFill.compositeOver(surface)
                check(p.reaction, chip)
                check(p.body, chip)
                check(p.reactionBorder, chip, icon = true)
            }
            check(p.onBadge, p.badge)
            check(p.onAccent, p.accent)
            check(p.onDangerFill, p.dangerFill)
            check(p.danger, p.dangerSurface)
            check(p.mediaInk, p.mediaScrim.compositeOver(Color.White))
            check(p.heading, p.headerAction)
            check(p.heading, p.homeStart)
            check(p.heading, p.homeEnd)
        }
    }

    @Test
    fun avatarColorsMatchDesktopEvenForSignedIds() {
        val slots = listOf(0x804459, 0x8C4939, 0x306A60, 0x295181, 0x67508D, 0x883967, 0x50519A, 0x24616B)
        for (p in palettes) {
            for ((index, rgb) in slots.withIndex()) {
                val fill = p.avatarColor(index.toLong())
                assertEquals(Color(0xFF000000 + rgb), fill)
                assertTrue((p.avatarInk.luminance() + 0.05f) / (fill.luminance() + 0.05f) >= 4.5f)
            }
            assertEquals(p.avatarColor(6), p.avatarColor(-14))
            assertEquals(p.avatarColor(0), p.avatarColor(Long.MIN_VALUE))
            assertEquals(p.avatarColor(7), p.avatarColor(Long.MAX_VALUE))
        }
    }
}
