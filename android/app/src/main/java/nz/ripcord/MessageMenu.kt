package nz.ripcord

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitLongPressOrCancellation
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.AddReaction
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.LinkOff
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import uniffi.ripcord.Emoji
import uniffi.ripcord.Message

internal enum class MessageAction(val title: String) {
    React("Add Reaction"), Copy("Copy Text"), RemovePreview("Remove Preview"), Edit("Edit"), Delete("Delete"),
}

internal fun Message.actions(
    mine: Boolean,
    isDirect: Boolean,
    canSend: Boolean,
    canReact: Boolean,
    canManage: Boolean,
) = buildList {
    if (canReact) add(MessageAction.React)
    if (content.isNotEmpty()) add(MessageAction.Copy)
    if (!isDirect && preview != null && (mine || canManage)) add(MessageAction.RemovePreview)
    if (mine && editable && canSend) add(MessageAction.Edit)
    if (mine) add(MessageAction.Delete)
}

private enum class Overlay { Actions, Picker, ConfirmDelete }

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun messageMenu(
    message: Message,
    text: String,
    emojis: List<Emoji>,
    url: (String) -> String,
    mine: Boolean,
    isDirect: Boolean,
    canSend: Boolean,
    canReact: Boolean,
    canManage: Boolean,
    onEdit: () -> Unit,
    onDelete: () -> Unit,
    onRemovePreview: () -> Unit,
    onReact: (String, Boolean) -> Unit,
    onCovered: (Boolean) -> Unit,
): Modifier {
    val actions = message.actions(mine, isDirect, canSend, canReact, canManage)
    if (actions.isEmpty()) return Modifier
    var overlay by remember(message.id, actions) { mutableStateOf<Overlay?>(null) }
    if (overlay != null) {
        // Keep the read marker paused across transitions. A remote delete can dispose the
        // entire row before either the sheet or the confirmation gets a dismiss callback.
        val covered by rememberUpdatedState(onCovered)
        DisposableEffect(message.id) {
            covered(true)
            onDispose { covered(false) }
        }
        val dismiss = { overlay = null }
        val context = LocalContext.current
        if (overlay == Overlay.ConfirmDelete) {
            AlertDialog(
                onDismissRequest = dismiss,
                title = { Text("Delete this message?") },
                dismissButton = { TextButton(onClick = dismiss) { Text("Cancel") } },
                confirmButton = {
                    TextButton(onClick = { dismiss(); onDelete() }) { Text("Delete", color = Dusk.danger) }
                },
            )
        } else {
            ModalBottomSheet(onDismissRequest = dismiss, containerColor = Dusk.chat) {
                if (overlay == Overlay.Picker) {
                    ReactionPicker(emojis, url, dismiss) { emoji ->
                        dismiss()
                        onReact(emoji, false)
                    }
                } else {
                    Column(Modifier.verticalScroll(rememberScrollState())) {
                        for (action in actions) {
                            MenuAction(action) {
                                when (action) {
                                    MessageAction.React -> overlay = Overlay.Picker
                                    MessageAction.Delete -> overlay = Overlay.ConfirmDelete
                                    MessageAction.Edit -> { dismiss(); onEdit() }
                                    MessageAction.RemovePreview -> { dismiss(); onRemovePreview() }
                                    MessageAction.Copy -> {
                                        context.getSystemService(ClipboardManager::class.java)
                                            ?.setPrimaryClip(ClipData.newPlainText("Message", text))
                                        dismiss()
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    val haptic = LocalHapticFeedback.current
    return Modifier.semantics {
        onLongClick("Message actions") { overlay = Overlay.Actions; true }
    }.pointerInput(message.id, actions) {
        // Observe presses on child controls too, but leave taps and scrolling to them.
        awaitEachGesture {
            val down = awaitFirstDown(requireUnconsumed = false)
            if (awaitLongPressOrCancellation(down.id) != null) {
                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                overlay = Overlay.Actions
                do {
                    val event = awaitPointerEvent(PointerEventPass.Initial)
                    event.changes.forEach { it.consume() }
                } while (event.changes.any { it.pressed })
            }
        }
    }
}

@Composable
private fun MenuAction(action: MessageAction, select: () -> Unit) {
    val icon = when (action) {
        MessageAction.React -> Icons.Outlined.AddReaction
        MessageAction.Copy -> Icons.Outlined.ContentCopy
        MessageAction.RemovePreview -> Icons.Outlined.LinkOff
        MessageAction.Edit -> Icons.Outlined.Edit
        MessageAction.Delete -> Icons.Outlined.Delete
    }
    val color = if (action == MessageAction.Delete) Dusk.danger else Dusk.body
    Row(
        Modifier.fillMaxWidth().clickable(role = Role.Button, onClick = select).padding(16.dp),
        horizontalArrangement = Arrangement.spacedBy(16.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, tint = color)
        Text(action.title, color = color)
    }
}
