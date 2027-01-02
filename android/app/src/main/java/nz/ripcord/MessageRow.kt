package nz.ripcord

import android.text.format.DateFormat
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import uniffi.ripcord.ChannelKind
import uniffi.ripcord.ClientState
import uniffi.ripcord.FileRef
import uniffi.ripcord.LinkPreview
import uniffi.ripcord.Message
import uniffi.ripcord.filePath
import java.time.Instant
import java.time.ZoneId

internal enum class MessageGrouping { NewDay, Byline, Grouped }

internal fun Message.grouping(previous: Message?, zone: ZoneId): MessageGrouping {
    fun day(time: Long) = Instant.ofEpochMilli(time).atZone(zone).toLocalDate()
    return when {
        previous == null || day(createdAt) != day(previous.createdAt) -> MessageGrouping.NewDay
        userId == previous.userId && createdAt - previous.createdAt < 300_000 -> MessageGrouping.Grouped
        else -> MessageGrouping.Byline
    }
}

@Composable
fun MessageRow(
    message: Message,
    previous: Message?,
    state: ClientState,
    directory: MemberDirectory,
    url: (String) -> String,
    isDirect: Boolean,
    canSend: Boolean,
    canReact: Boolean,
    canRetract: Boolean,
    canManage: Boolean,
    onEdit: () -> Unit,
    onDelete: () -> Unit,
    onRemovePreview: () -> Unit,
    onReact: (String, Boolean) -> Unit,
    onCovered: ((Boolean) -> Unit)?,
    attachment: @Composable (FileRef) -> Unit,
) {
    val names = if (isDirect) directory.directNames else directory.profileNames
    val author = names[message.userId] ?: "Deleted user"
    val me = state.me.id
    val mention = Dusk.mention
    val tag = Dusk.mentionTag
    val accent = Dusk.accent
    val body = remember(message.content, me, names, state.emojis, mention, tag, accent) {
        messageText(
            message.content, me, names::get, { id -> state.emojis.firstOrNull { it.id == id }?.name },
            SpanStyle(color = mention, background = tag), SpanStyle(color = accent, textDecoration = TextDecoration.Underline),
        )
    }
    val grouping = message.grouping(previous, ZoneId.systemDefault())
    val grouped = grouping == MessageGrouping.Grouped
    val stacked = LocalDensity.current.fontScale >= 1.5f
    val time = DateFormat.getTimeFormat(LocalContext.current).format(message.createdAt)
    val menu = if (onCovered == null) Modifier else messageMenu(
        message, body.text.text, state.emojis, url, me == message.userId, isDirect, canSend, canReact, canManage,
        onEdit, onDelete, onRemovePreview, onReact, onCovered,
    )
    val highlight = if (body.mentioned) {
        Modifier.background(Dusk.mentionRow).drawBehind {
            val width = 2.dp.toPx()
            val x = if (layoutDirection == LayoutDirection.Ltr) 0f else size.width - width
            drawRect(mention, Offset(x, 0f), Size(width, size.height))
        }.padding(vertical = 4.dp)
    } else Modifier
    val avatar: @Composable () -> Unit = {
        MemberAvatar(
            directory.profileNames[message.userId] ?: author, message.userId,
            directory.byId[message.userId]?.avatar?.let { url(filePath(it)) },
        )
    }
    Column {
        if (grouping == MessageGrouping.NewDay) DayDivider(message.createdAt)
        Row(
            Modifier.fillMaxWidth().padding(top = if (grouped) 4.dp else 16.dp)
                .then(menu).then(highlight).padding(horizontal = 16.dp),
            horizontalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (!stacked) {
                if (grouped) Spacer(Modifier.width(40.dp)) else avatar()
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Column(
                    Modifier.fillMaxWidth().semantics(mergeDescendants = true) {
                        if (body.mentioned) stateDescription = "Mentions you"
                    },
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (!grouped) {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            if (stacked) {
                                avatar()
                                Column {
                                    Author(author)
                                    Timestamp(time)
                                }
                            } else {
                                Author(author, Modifier.weight(1f, fill = false).alignByBaseline())
                                Timestamp(time, Modifier.alignByBaseline())
                            }
                        }
                    }
                    if (body.text.isNotEmpty() || message.updatedAt != null) {
                        val stamp = MaterialTheme.typography.bodySmall.toSpanStyle().copy(color = Dusk.secondary)
                        val display = if (message.updatedAt == null) body.text else buildAnnotatedString {
                            append(body.text)
                            withStyle(stamp) { append(" (edited)") }
                        }
                        Text(display, color = Dusk.body, style = MaterialTheme.typography.bodyLarge)
                    }
                }
                if (!isDirect) {
                    message.preview?.takeIf { isWebLink(it.url) }?.let { PreviewCard(it, url) }
                    message.files.forEach { attachment(it) }
                }
                if (message.reactions.isNotEmpty()) {
                    val pair = isDirect && state.directs.any { it.id == message.channelId && it.kind == ChannelKind.DIRECT }
                    MessageReactions(message.reactions, me, state.emojis, url, pair, canReact, canRetract, onReact)
                }
            }
        }
    }
}

@Composable
private fun Author(name: String, modifier: Modifier = Modifier) {
    Text(name, modifier, color = Dusk.heading, style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
}

@Composable
private fun Timestamp(time: String, modifier: Modifier = Modifier) {
    Text(time, modifier, color = Dusk.secondary, style = MaterialTheme.typography.bodySmall)
}

@Composable
private fun DayDivider(createdAt: Long) {
    val locale = LocalConfiguration.current.locales[0]
    val format = remember(locale) { DateFormat.getBestDateTimePattern(locale, "MMMd") }
    Row(
        Modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        HorizontalDivider(Modifier.weight(1f), color = Dusk.rule)
        Timestamp(DateFormat.format(format, createdAt).toString())
        HorizontalDivider(Modifier.weight(1f), color = Dusk.rule)
    }
}

@Composable
private fun PreviewCard(preview: LinkPreview, url: (String) -> String) {
    val image = preview.image?.let(url)?.takeIf { it.isNotEmpty() }
    val handler = LocalUriHandler.current
    val shape = RoundedCornerShape(8.dp)
    val thumbnail = RoundedCornerShape(4.dp)
    Column(
        Modifier.widthIn(max = 260.dp).fillMaxWidth().clip(shape).background(Dusk.raised)
            .border(1.dp, Dusk.controlBorder, shape)
            .clickable(role = Role.Button, onClickLabel = "Open link") {
                try {
                    handler.openUri(preview.url)
                } catch (_: IllegalArgumentException) {
                    // No browser installed, just as for Compose's inline links.
                }
            }.padding(12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                preview.siteName?.let {
                    Text(it, color = Dusk.secondary, style = MaterialTheme.typography.bodySmall, maxLines = 1, overflow = TextOverflow.Ellipsis)
                }
                Text(preview.title, color = Dusk.heading, style = MaterialTheme.typography.titleMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
                preview.description?.let {
                    Text(it, color = Dusk.secondary, style = MaterialTheme.typography.bodySmall,
                        maxLines = if (image == null) 4 else 2, overflow = TextOverflow.Ellipsis)
                }
            }
            if (image != null && !preview.video) ServerImage(image, null, Modifier.size(64.dp).clip(thumbnail))
        }
        if (image != null && preview.video) {
            ServerImage(image, null, Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(thumbnail)) {
                Icon(Icons.Default.PlayArrow, "Video", tint = Dusk.mediaInk,
                    modifier = Modifier.align(Alignment.Center).background(Dusk.mediaScrim, CircleShape).padding(10.dp))
            }
        }
    }
}
