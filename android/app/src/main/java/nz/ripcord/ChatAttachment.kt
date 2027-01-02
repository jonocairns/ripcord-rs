package nz.ripcord

import android.content.ActivityNotFoundException
import android.content.Intent
import android.graphics.ImageDecoder
import android.text.format.Formatter
import android.widget.Toast
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.Download
import androidx.compose.material.icons.outlined.PlayCircle
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.FileProvider
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.ripcord.Client
import uniffi.ripcord.FileRef

@Composable
fun ChatAttachment(client: Client, file: FileRef, onError: (String) -> Unit, onCovered: (Boolean) -> Unit) {
    key(client, file) {
        var viewing by remember { mutableStateOf(false) }
        val image = file.mimeType.startsWith("image/")
        val playable = file.mimeType in playableAttachments
        val shape = MaterialTheme.shapes.medium
        val name = attachmentName(file.originalName)
        val card = Modifier.sizeIn(minWidth = 48.dp, minHeight = 48.dp, maxWidth = 260.dp)
            .clip(shape).background(Dusk.raised)
            .clickable(role = Role.Button, onClickLabel = if (playable) "Play" else "Open") { viewing = true }
        if (image) {
            Box(card.sizeIn(maxHeight = 220.dp), contentAlignment = Alignment.Center) {
                AttachmentImage(client, file, name, fullScreen = false)
            }
        } else {
            Row(
                card.fillMaxWidth().border(1.dp, Dusk.controlBorder, shape).padding(12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Icon(if (playable) Icons.Outlined.PlayCircle else Icons.Outlined.Description, null, tint = Dusk.secondary)
                Column(Modifier.weight(1f)) {
                    Text(name, color = Dusk.accent, style = MaterialTheme.typography.labelLarge,
                        maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                    Text(Formatter.formatShortFileSize(LocalContext.current, file.size),
                        color = Dusk.secondary, style = MaterialTheme.typography.bodySmall)
                }
            }
        }
        if (viewing) {
            val covered by rememberUpdatedState(onCovered)
            DisposableEffect(Unit) {
                covered(true)
                onDispose { covered(false) }
            }
            val close = { viewing = false }
            Dialog(onDismissRequest = close, properties = DialogProperties(
                usePlatformDefaultWidth = false, decorFitsSystemWindows = false,
            )) {
                var failed by remember { mutableStateOf(false) }
                Column(Modifier.fillMaxSize().background(Dusk.mediaBackdrop).safeDrawingPadding()) {
                    AttachmentActions(client, file, name, close) { message ->
                        close()
                        onError(message)
                    }
                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                        when {
                            image -> AttachmentImage(client, file, name, fullScreen = true)
                            failed -> Text("Couldn’t play this file.", color = Dusk.mediaInk)
                            playable -> AttachmentPlayer(client, file) { failed = true }
                            file.mimeType == "text/plain" && file.size in 1..65536L -> AttachmentText(client, file)
                            else -> Text("Open in another app or save to Downloads.",
                                Modifier.padding(24.dp), color = Dusk.mediaInk)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun AttachmentImage(client: Client, file: FileRef, name: String, fullScreen: Boolean) {
    val context = LocalContext.current
    var image by remember { mutableStateOf<ImageBitmap?>(null) }
    var failed by remember { mutableStateOf(false) }
    // Never promote the thumbnail into the viewer: opening needs a fresh access check.
    LaunchedEffect(Unit) {
        try {
            image = client.withAttachment(context, file) {
                decodeChatImage(ImageDecoder.createSource(it), if (fullScreen) 2048 else 780).asImageBitmap()
            }
        } catch (_: Exception) {
            ensureActive()
            failed = true
        }
    }
    val bitmap = image
    if (bitmap != null) {
        Image(bitmap, name, if (fullScreen) Modifier.fillMaxSize() else Modifier)
    } else {
        Box(Modifier.size(200.dp, 150.dp), contentAlignment = Alignment.Center) {
            val ink = if (fullScreen) Dusk.mediaInk else Dusk.secondary
            if (failed) {
                Text(if (fullScreen) "Couldn’t load the image." else name,
                    Modifier.padding(12.dp), color = ink, maxLines = 2, overflow = TextOverflow.Ellipsis)
            } else {
                CircularProgressIndicator(Modifier.semantics { contentDescription = "Loading $name" }, color = ink)
            }
        }
    }
}

@Composable
private fun AttachmentText(client: Client, file: FileRef) {
    val context = LocalContext.current
    var text by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(Unit) {
        text = try {
            client.withAttachment(context, file) { it.readText() }
        } catch (_: Exception) {
            ensureActive()
            "Couldn’t load the file."
        }
    }
    val content = text
    if (content == null) CircularProgressIndicator(color = Dusk.mediaInk)
    else Text(content, Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), color = Dusk.mediaInk)
}

private enum class FileAction { Open, Save }

@Composable
private fun AttachmentActions(client: Client, file: FileRef, name: String, close: () -> Unit, onError: (String) -> Unit) {
    val context = LocalContext.current
    var action by remember { mutableStateOf<FileAction?>(null) }
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { action = null }
    LaunchedEffect(action) {
        val request = action ?: return@LaunchedEffect
        try {
            client.withAttachment(context, file) { local ->
                when (request) {
                    FileAction.Save -> saveAttachment(context, file, local)
                    FileAction.Open -> {
                        val uri = FileProvider.getUriForFile(context, "${context.packageName}.attachments", local, name)
                        val intent = Intent(Intent.ACTION_VIEW).setDataAndType(uri, file.mimeType)
                            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                        withContext(Dispatchers.Main) {
                            launcher.launch(intent)
                            // The activity result or leaving the viewer cancels this effect and deletes the copy.
                            awaitCancellation()
                        }
                    }
                }
            }
            Toast.makeText(context, "Saved to Downloads", Toast.LENGTH_SHORT).show()
            action = null
        } catch (_: ActivityNotFoundException) {
            action = null
            Toast.makeText(context, "No app can open this file. Try saving it instead.", Toast.LENGTH_LONG).show()
        } catch (_: Exception) {
            ensureActive()
            onError(if (request == FileAction.Save) "Couldn’t save the file." else "Couldn’t open the file.")
        }
    }
    Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = close) { Icon(Icons.Outlined.Close, "Close", tint = Dusk.mediaInk) }
        Text(name, Modifier.weight(1f), color = Dusk.mediaInk, style = MaterialTheme.typography.titleMedium,
            maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        if (action != null) {
            CircularProgressIndicator(Modifier.padding(12.dp).size(24.dp), color = Dusk.mediaInk)
        } else {
            IconButton(onClick = { action = FileAction.Open }) {
                Icon(Icons.AutoMirrored.Outlined.OpenInNew, "Open in another app", tint = Dusk.mediaInk)
            }
            IconButton(onClick = { action = FileAction.Save }) {
                Icon(Icons.Outlined.Download, "Save to Downloads", tint = Dusk.mediaInk)
            }
        }
    }
}
