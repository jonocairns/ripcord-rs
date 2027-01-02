package nz.ripcord

import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import org.commonmark.ext.gfm.strikethrough.Strikethrough
import org.commonmark.ext.gfm.strikethrough.StrikethroughExtension
import org.commonmark.node.Code
import org.commonmark.node.CustomNode
import org.commonmark.node.Emphasis
import org.commonmark.node.HardLineBreak
import org.commonmark.node.HtmlInline
import org.commonmark.node.Link
import org.commonmark.node.Node
import org.commonmark.node.SoftLineBreak
import org.commonmark.node.StrongEmphasis
import org.commonmark.node.Text
import org.commonmark.parser.IncludeSourceSpans
import org.commonmark.parser.Parser
import org.commonmark.parser.beta.InlineContentParser
import org.commonmark.parser.beta.InlineContentParserFactory
import org.commonmark.parser.beta.ParsedInline
import java.net.URI
import java.net.URISyntaxException

private class Mention(val id: Long?) : CustomNode()
private class CustomEmoji(val name: String, val id: Long?) : CustomNode()

internal val customEmojiToken = Regex("<:([a-zA-Z0-9_]+):([0-9]+)>")
private val mentionToken = Regex("<@([0-9]+)>")

// Parse tokens alongside Markdown. Escaped brackets, entities and code can all display the
// same characters as a mention, but none should expand a name or highlight the reader's row.
private object MessageTokens : InlineContentParserFactory {
    override fun getTriggerCharacters() = setOf('<')

    override fun create() = InlineContentParser { state ->
        val scanner = state.scanner()
        val start = scanner.position()
        if (!scanner.next("<@") && !scanner.next("<:")) return@InlineContentParser ParsedInline.none()
        scanner.match { it.isLetterOrDigit() || it == '_' || it == ':' }
        if (!scanner.next('>')) return@InlineContentParser ParsedInline.none()
        val token = scanner.getSource(start, scanner.position()).content
        val node = mentionToken.matchEntire(token)?.let { Mention(it.groupValues[1].toLongOrNull()) }
            ?: customEmojiToken.matchEntire(token)?.let {
                CustomEmoji(it.groupValues[1], it.groupValues[2].toLongOrNull())
            } ?: return@InlineContentParser ParsedInline.none()
        ParsedInline.of(node, scanner.position())
    }
}

private val markdown = Parser.builder()
    .enabledBlockTypes(emptySet())
    .includeSourceSpans(IncludeSourceSpans.BLOCKS)
    .extensions(listOf(StrikethroughExtension.create()))
    .customInlineContentParserFactory(MessageTokens)
    .build()

// Chat is untrusted input. Neither an explicit Markdown link nor a server preview should
// launch a file, intent or other app-specific URI.
internal fun isWebLink(url: String): Boolean {
    val uri = try {
        URI(url)
    } catch (_: URISyntaxException) {
        return false
    }
    return (uri.scheme.equals("https", true) || uri.scheme.equals("http", true)) && !uri.host.isNullOrEmpty()
}

internal data class MessageText(val text: AnnotatedString, val mentioned: Boolean)

private val whitespace = Regex("[\\s\\p{Z}]+")

fun messagePreview(content: String, names: Map<Long, String>, emojis: Map<Long, String>): String {
    val parsed = messageText(content, null, names::get, emojis::get, SpanStyle(), SpanStyle())
    return parsed.text.text.trim().replace(whitespace, " ").ifEmpty { "Attachment" }
}

internal fun messageText(
    content: String,
    me: Long?,
    name: (Long) -> String?,
    emojiName: (Long) -> String?,
    mentionStyle: SpanStyle,
    linkStyle: SpanStyle,
): MessageText {
    var mentioned = false
    val text = buildAnnotatedString {
        fun renderChildren(parent: Node) {
            var node = parent.firstChild
            while (node != null) {
                val current = node
                when (current) {
                    is Text -> append(current.literal)
                    is HtmlInline -> append(current.literal)
                    is SoftLineBreak, is HardLineBreak -> append('\n')
                    is Code -> withStyle(SpanStyle(fontFamily = FontFamily.Monospace)) { append(current.literal) }
                    is StrongEmphasis -> withStyle(SpanStyle(fontWeight = FontWeight.Bold)) { renderChildren(current) }
                    is Emphasis -> withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { renderChildren(current) }
                    is Strikethrough -> withStyle(SpanStyle(textDecoration = TextDecoration.LineThrough)) {
                        renderChildren(current)
                    }
                    is Mention -> {
                        if (me != null && current.id == me) mentioned = true
                        withStyle(mentionStyle.copy(fontWeight = FontWeight.Bold)) {
                            append("@${current.id?.let(name) ?: "unknown user"}")
                        }
                    }
                    is CustomEmoji -> append(":${current.id?.let(emojiName) ?: current.name}:")
                    is Link -> if (isWebLink(current.destination)) {
                        withLink(LinkAnnotation.Url(current.destination, TextLinkStyles(linkStyle))) {
                            renderChildren(current)
                        }
                    } else renderChildren(current)
                    else -> renderChildren(current) // Image alt text only. Never fetch remote images.
                }
                node = current.next
            }
        }

        // Restore the gaps CommonMark discards between paragraphs, including blank lines.
        var offset = 0
        var block = markdown.parse(content).firstChild
        while (block != null) {
            val spans = block.sourceSpans
            if (spans.isNotEmpty() && block.firstChild != null) {
                append(content, offset, spans.first().inputIndex)
                renderChildren(block)
                offset = spans.last().inputIndex + spans.last().length
            }
            block = block.next
        }
        append(content, offset, content.length)
    }
    return MessageText(text, mentioned)
}
