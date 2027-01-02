package nz.ripcord

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.PickVisualMediaRequest
import androidx.activity.result.contract.ActivityResultContracts.PickVisualMedia
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.AddCircle
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.ripcord.Member

@Composable
internal fun ChatComposer(
    chat: ChatModel,
    title: String,
    participants: List<Member>,
    connected: Boolean,
    canAttach: Boolean,
    covered: Boolean,
) {
    val draft = chat.draft
    val editing = draft.editing != null
    val context = LocalContext.current.applicationContext
    val picker = rememberLauncherForActivityResult(PickVisualMedia()) { uri ->
        if (uri != null) chat.attach(context, uri)
    }
    var focused by remember { mutableStateOf(false) }
    val focus = remember { FocusRequester() }
    val keyboard = LocalSoftwareKeyboardController.current
    LaunchedEffect(draft.editing, covered) {
        if (editing && !covered) {
            focus.requestFocus()
            keyboard?.show()
        }
    }

    if (editing) {
        Row(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Default.Edit, null, Modifier.size(18.dp), tint = Dusk.secondary)
            Text("Editing message", Modifier.weight(1f).padding(horizontal = 8.dp),
                style = MaterialTheme.typography.labelLarge, color = Dusk.secondary)
            IconButton(onClick = { draft.edit(null) }) { Icon(Icons.Default.Close, "Cancel editing") }
        }
    } else if (draft.photos.isNotEmpty() || draft.uploading > 0) {
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(start = 12.dp, top = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for (photo in draft.photos) key(photo.file.id) {
                Box(Modifier.size(72.dp)) {
                    Image(photo.preview.asImageBitmap(), "Attached ${photo.file.originalName}",
                        Modifier.fillMaxSize().clip(RoundedCornerShape(12.dp)), contentScale = ContentScale.Crop)
                    IconButton(onClick = { chat.removePhoto(photo.file.id) }, enabled = !draft.sending,
                        modifier = Modifier.align(Alignment.TopEnd)) {
                        Icon(Icons.Default.Close, "Remove ${photo.file.originalName}",
                            Modifier.background(Dusk.mediaScrim, CircleShape).padding(4.dp), tint = Dusk.mediaInk)
                    }
                }
            }
            if (draft.uploading > 0) Box(Modifier.size(72.dp), contentAlignment = Alignment.Center) {
                CircularProgressIndicator(Modifier.size(28.dp).semantics { contentDescription = "Uploading" })
            }
        }
    }

    val input = draft.input
    val token = input.text.takeLastWhile { !it.isWhitespace() }
    if (focused && token.startsWith('@') && input.selection == TextRange(input.text.length)) {
        val query = token.drop(1)
        Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            for (member in participants) {
                if (!member.banned && member.name.contains(query, ignoreCase = true)) {
                    SuggestionChip(onClick = {
                        val text = input.text.dropLast(token.length) + "<@${member.id}> "
                        draft.input = TextFieldValue(text, TextRange(text.length))
                        chat.typed()
                    }, label = { Text("@${member.name}", color = Dusk.mention) })
                }
            }
        }
    }

    val attach = canAttach && !editing
    val hasContent = input.text.isNotBlank() || (!editing && draft.photos.isNotEmpty())
    val enabled = connected && !draft.sending && (editing || draft.uploading == 0)
    val shape = RoundedCornerShape(24.dp)
    val hint = if (title.length > 24 || LocalDensity.current.fontScale > 1.3f) "Message" else "Message $title"
    Row(
        Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp)
            .background(Dusk.raised, shape)
            .border(if (focused) 2.dp else 1.dp, if (focused) Dusk.focus else Dusk.controlBorder, shape)
            .padding(start = if (attach) 2.dp else 16.dp, end = if (hasContent) 2.dp else 16.dp, top = 2.dp, bottom = 2.dp),
        verticalAlignment = Alignment.Bottom,
    ) {
        if (attach) {
            IconButton(onClick = { picker.launch(PickVisualMediaRequest(PickVisualMedia.ImageOnly)) },
                enabled = connected && !draft.sending) {
                Icon(Icons.Default.AddCircle, "Attach a photo", tint = Dusk.secondary)
            }
        }
        BasicTextField(
            value = input,
            enabled = !covered,
            onValueChange = {
                val changed = draft.input.text != it.text
                draft.input = it
                if (changed && it.text.isNotEmpty()) chat.typed()
            },
            modifier = Modifier.weight(1f).focusRequester(focus).onFocusChanged { focused = it.isFocused }
                .semantics { contentDescription = "Message $title" },
            textStyle = MaterialTheme.typography.bodyLarge.copy(color = Dusk.body),
            cursorBrush = SolidColor(Dusk.accent),
            keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.Sentences),
            maxLines = 5,
            decorationBox = { inner ->
                Box(Modifier.fillMaxWidth().heightIn(min = 48.dp).padding(vertical = 10.dp),
                    contentAlignment = Alignment.CenterStart) {
                    if (input.text.isEmpty()) Text(hint, color = Dusk.secondary, maxLines = 1,
                        overflow = TextOverflow.Ellipsis, style = MaterialTheme.typography.bodyLarge)
                    inner()
                }
            },
        )
        if (hasContent) {
            val (icon, label) = when {
                draft.retry -> Icons.Default.Refresh to "Retry"
                editing -> Icons.Default.Check to "Save edit"
                else -> Icons.AutoMirrored.Filled.Send to "Send message"
            }
            IconButton(onClick = chat::submit, enabled = enabled) {
                val bg = if (enabled) Dusk.accent else Dusk.controlHighlight
                val fg = if (enabled) Dusk.onAccent else Dusk.secondary
                if (draft.sending) CircularProgressIndicator(Modifier.size(24.dp), color = Dusk.secondary, strokeWidth = 2.dp)
                else Icon(icon, label, Modifier.size(38.dp).background(bg, CircleShape).padding(9.dp), tint = fg)
            }
        }
    }
}
