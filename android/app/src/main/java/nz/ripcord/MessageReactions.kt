package nz.ripcord

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import uniffi.ripcord.Emoji
import uniffi.ripcord.Reaction
import uniffi.ripcord.filePath

private val quickReactions = listOf("👍", "❤️", "😂", "🎉", "😮", "😢", "🔥", "👀")
private val deletedEmoji = Regex(":[a-zA-Z0-9_]+:")

internal enum class ReactionAction { Toggle, Withdraw }

internal data class ReactionChip(
    val emoji: String,
    val count: Int,
    val reacted: Boolean,
    val label: String,
    val custom: Emoji?,
) {
    fun action(pair: Boolean, canReact: Boolean, canRetract: Boolean): ReactionAction? {
        if (custom == null && deletedEmoji.matches(label)) return null
        // A stale tap must never add a pair reaction back, even if a block is private.
        if (pair && reacted) return if (canReact || canRetract) ReactionAction.Withdraw else null
        return if (canReact) ReactionAction.Toggle else null
    }
}

internal fun reactionChips(reactions: List<Reaction>, me: Long, emojis: List<Emoji>): List<ReactionChip> =
    reactions.groupBy { it.emoji }.map { (emoji, group) ->
        val token = customEmojiToken.matchEntire(emoji)
        val id = token?.groupValues?.get(2)?.toLongOrNull()
        val custom = id?.let { emojis.firstOrNull { it.id == id } }
        val label = if (token == null) emoji else ":${token.groupValues[1]}:"
        ReactionChip(emoji, group.size, group.any { it.userId == me }, label, custom)
    }

@Composable
internal fun MessageReactions(
    reactions: List<Reaction>,
    me: Long,
    emojis: List<Emoji>,
    url: (String) -> String,
    pair: Boolean,
    canReact: Boolean,
    canRetract: Boolean,
    onReact: (String, Boolean) -> Unit,
) {
    val chips = remember(reactions, me, emojis) { reactionChips(reactions, me, emojis) }
    val shape = RoundedCornerShape(8.dp)
    FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        for (chip in chips) {
            val action = chip.action(pair, canReact, canRetract)
            Box(
                Modifier.clip(shape)
                    .clickable(enabled = action != null, role = Role.Button) {
                        onReact(chip.emoji, action == ReactionAction.Withdraw)
                    }
                    .semantics { selected = chip.reacted }
                    .sizeIn(minWidth = 48.dp, minHeight = 48.dp),
                contentAlignment = Alignment.Center,
            ) {
                val color = if (chip.reacted) Dusk.body else Dusk.secondary
                Row(
                    Modifier.background(if (chip.reacted) Dusk.reactionFill else Dusk.raised, shape)
                        .then(if (chip.reacted) Modifier.border(1.dp, Dusk.reactionBorder, shape) else Modifier)
                        .padding(horizontal = 8.dp, vertical = 4.dp)
                        .clearAndSetSemantics { contentDescription = "${chip.label}, ${chip.count}" },
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (chip.custom != null) {
                        ServerImage(url(filePath(chip.custom.file)), null, Modifier.size(18.dp), ContentScale.Fit)
                    } else {
                        Text(chip.label, color = color, style = MaterialTheme.typography.bodyLarge)
                    }
                    Text(chip.count.toString(), color = color, style = MaterialTheme.typography.labelLarge)
                }
            }
        }
    }
}

@Composable
internal fun ReactionPicker(
    emojis: List<Emoji>,
    url: (String) -> String,
    dismiss: () -> Unit,
    pick: (String) -> Unit,
) {
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Text("Add Reaction", Modifier.weight(1f), color = Dusk.heading, style = MaterialTheme.typography.titleMedium)
        TextButton(onClick = dismiss) { Text("Cancel") }
    }
    LazyVerticalGrid(
        columns = GridCells.Adaptive(52.dp),
        modifier = Modifier.heightIn(max = 360.dp),
        contentPadding = PaddingValues(16.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        items(quickReactions) { emoji ->
            ReactionChoice(emoji, { pick(emoji) }) {
                Text(emoji, style = MaterialTheme.typography.headlineMedium)
            }
        }
        items(emojis, key = { it.id }) { emoji ->
            ReactionChoice(":${emoji.name}:", { pick("<:${emoji.name}:${emoji.id}>") }) {
                ServerImage(url(filePath(emoji.file)), null, Modifier.size(34.dp), ContentScale.Fit)
            }
        }
    }
}

@Composable
private fun ReactionChoice(label: String, pick: () -> Unit, content: @Composable () -> Unit) {
    Box(
        Modifier.clip(RoundedCornerShape(12.dp)).background(Dusk.raised)
            .clickable(role = Role.Button, onClick = pick).heightIn(min = 52.dp),
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.clearAndSetSemantics { contentDescription = label }) { content() }
    }
}
