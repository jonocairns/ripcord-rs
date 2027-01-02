package nz.ripcord

import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.ripcord.Emoji
import uniffi.ripcord.FileRef
import uniffi.ripcord.LinkPreview
import uniffi.ripcord.Message
import uniffi.ripcord.Reaction
import java.time.Instant
import java.time.ZoneId

class MessageRowTest {
    private val names = mapOf(2L to "Sam", 12L to "Sam", 3L to "Jo *Ops*")
    private val emojis = mapOf(4L to "party_time")
    private val message = Message(1, 5, 2, "Hi", true, 0, null, emptyList(), emptyList(), null)

    private fun render(content: String, me: Long = 2) =
        messageText(content, me, names::get, emojis::get, SpanStyle(), SpanStyle())

    @Test fun mentionUsesWireIdentityOutsideCodeAndEscapes() {
        val input = "**@Sam** `<@2>` \\<@2\\> &lt;@2&gt; *<@12><@3>* <@99>"
        val (text, mentioned) = render(input)
        assertEquals("@Sam <@2> <@2> <@2> @Sam@Jo *Ops* @unknown user", text.text)
        assertFalse(mentioned)
        assertTrue(render(input, me = 12).mentioned)
        assertTrue(render("\\<@2\\> <@2>").mentioned)
        val jo = text.text.indexOf("@Jo")
        val styles = text.spanStyles.filter { jo in it.start until it.end }.map { it.item }
        assertTrue(styles.any { it.fontWeight == FontWeight.Bold })
        assertTrue(styles.any { it.fontStyle == FontStyle.Italic })
        assertTrue(text.spanStyles.any { it.item.fontFamily == FontFamily.Monospace })
    }

    @Test fun inlineFormattingAndServerNamesSurviveCopyAndInboxPreview() {
        val input = "Hi <@3>, <:old:4><:gone:6>\n\n~~done~~ [notes](https://example.org)"
        val text = render(input).text
        assertEquals("Hi @Jo *Ops*, :party_time::gone:\n\ndone notes", text.text)
        assertTrue(text.spanStyles.any { it.item.textDecoration == TextDecoration.LineThrough })
        val link = text.getLinkAnnotations(0, text.length).single()
        assertEquals("notes", text.text.substring(link.start, link.end))
        assertEquals("https://example.org", (link.item as LinkAnnotation.Url).url)
        assertEquals("Hi @Jo *Ops*, :party_time::gone: done notes", messagePreview(input, names, emojis))
        assertEquals("Attachment", messagePreview("  \n", names, emojis))
    }

    @Test fun noAppIntentsOrRemoteImagesFromMarkdown() {
        val text = render("[tap](intent://example.org) ![alt](https://example.org/image)").text
        assertEquals("tap alt", text.text)
        assertTrue(text.getLinkAnnotations(0, text.length).isEmpty())
        assertFalse(isWebLink("https:/missing-authority"))
        assertFalse(isWebLink("file:///tmp/example"))
        assertTrue(isWebLink("http://localhost:8080/news"))
    }

    @Test fun fiveMinutesAnotherAuthorOrLocalMidnightStartNewGroups() {
        val zone = ZoneId.of("Pacific/Auckland")
        val midnight = Instant.parse("2026-12-31T11:00:00Z").toEpochMilli()
        val first = message.copy(createdAt = midnight)
        assertEquals(MessageGrouping.NewDay, first.grouping(null, zone))
        assertEquals(MessageGrouping.NewDay, first.grouping(message.copy(createdAt = midnight - 1), zone))
        assertEquals(MessageGrouping.Grouped, message.copy(createdAt = midnight + 299_999).grouping(first, zone))
        assertEquals(MessageGrouping.Byline, message.copy(createdAt = midnight + 300_000).grouping(first, zone))
        assertEquals(MessageGrouping.Byline, first.copy(userId = 3).grouping(first, zone))
    }

    @Test fun blockedPairCanOnlyWithdrawAndStaleTapsCannotAddBack() {
        val (mine, theirs) = reactionChips(
            listOf(Reaction(1, "👍", 0), Reaction(3, "🎉", 1), Reaction(2, "👍", 2)), 2, emptyList(),
        )
        assertEquals("👍", mine.emoji)
        assertEquals(2, mine.count)
        assertEquals(ReactionAction.Withdraw, mine.action(pair = true, canReact = false, canRetract = true))
        assertNull(theirs.action(pair = true, canReact = false, canRetract = true))
        assertNull(mine.action(pair = true, canReact = false, canRetract = false))
        assertEquals(ReactionAction.Withdraw, mine.action(pair = true, canReact = true, canRetract = false))
        assertEquals(ReactionAction.Toggle, theirs.action(pair = true, canReact = true, canRetract = false))
        assertEquals(ReactionAction.Toggle, mine.action(pair = false, canReact = true, canRetract = false))
        assertNull(mine.action(pair = false, canReact = false, canRetract = true))
    }

    @Test fun removedCustomEmojiStayReadableButDisabled() {
        val file = FileRef(1, "p.png", "p.png", "image/png", 3, null)
        val party = Emoji(4, "party", file, 2, 0)
        val chips = reactionChips(
            listOf("<:party:4>", "<:old_1:7>", ":gone:").map { Reaction(2, it, 0) }, 2, listOf(party),
        )
        assertEquals(listOf(":party:", ":old_1:", ":gone:"), chips.map { it.label })
        assertEquals(party, chips.first().custom)
        assertEquals(ReactionAction.Toggle, chips.first().action(false, true, false))
        for (chip in chips.drop(1)) assertNull(chip.action(true, true, true))
    }

    @Test fun managersCanStripChannelPreviewsButOnlyAuthorsCanEditOrDelete() {
        val post = message.copy(preview = LinkPreview("https://example.org", "Title", null, null, null, false))
        assertEquals(
            listOf(MessageAction.React, MessageAction.Copy, MessageAction.RemovePreview),
            post.actions(mine = false, isDirect = false, canSend = true, canReact = true, canManage = true),
        )
        assertEquals(
            listOf(MessageAction.Copy, MessageAction.RemovePreview, MessageAction.Delete),
            post.actions(mine = true, isDirect = false, canSend = false, canReact = false, canManage = false),
        )
        assertEquals(
            listOf(MessageAction.Copy, MessageAction.Edit, MessageAction.Delete),
            post.actions(mine = true, isDirect = true, canSend = true, canReact = false, canManage = true),
        )
        val photo = message.copy(content = "", editable = false)
        assertEquals(listOf(MessageAction.Delete), photo.actions(true, false, true, false, false))
        assertTrue(photo.actions(false, false, true, false, true).isEmpty())
    }
}
