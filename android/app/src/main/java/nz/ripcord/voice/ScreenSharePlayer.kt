package nz.ripcord.voice

import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.FullscreenExit
import androidx.compose.material.icons.filled.ZoomOutMap
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalAccessibilityManager
import androidx.compose.ui.semantics.*
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import nz.ripcord.Dusk

@Composable
internal fun VideoStage(video: (@Composable () -> Unit)?, modifier: Modifier) {
    Box(modifier.background(Dusk.stage), contentAlignment = Alignment.Center) {
        if (video == null) CircularProgressIndicator(Modifier.size(32.dp), color = Dusk.mediaInk)
        else video()
    }
}

// Fill the route, leaving the shell's camera and screen stop controls accessible.
@Composable
internal fun ScreenSharePlayer(title: String, video: (@Composable () -> Unit)?, onMinimise: () -> Unit, onStop: () -> Unit) {
    BackHandler(onBack = onMinimise)
    var zoom by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    var controls by remember { mutableStateOf(true) }
    val timeout = LocalAccessibilityManager.current?.calculateRecommendedTimeoutMillis(3000,
        containsIcons = true, containsText = true, containsControls = true) ?: 3000L
    LaunchedEffect(controls, zoom, timeout) {
        if (controls) {
            delay(timeout)
            controls = false
        }
    }
    BoxWithConstraints(Modifier.fillMaxSize().clipToBounds()) {
        val bounds = constraints
        fun adjust(scale: Float, pan: Offset = Offset.Zero) {
            zoom = scale.coerceIn(1f, 4f)
            val x = bounds.maxWidth * (zoom - 1) / 2
            val y = bounds.maxHeight * (zoom - 1) / 2
            offset = Offset((offset.x + pan.x).coerceIn(-x, x), (offset.y + pan.y).coerceIn(-y, y))
            controls = true
        }
        val gestures = rememberTransformableState { centroid, change, pan, _ ->
            val scale = (zoom * change).coerceIn(1f, 4f)
            val center = Offset(bounds.maxWidth / 2f, bounds.maxHeight / 2f)
            val focus = if (centroid == Offset.Unspecified) center else centroid
            adjust(scale, pan + (center + offset - focus) * (scale / zoom - 1))
        }
        VideoStage(video, Modifier.fillMaxSize().transformable(gestures)
            .pointerInput(bounds) {
                detectTapGestures(onTap = { controls = !controls },
                    onDoubleTap = { adjust(if (zoom == 1f) 2f else 1f) })
            }.clearAndSetSemantics {
                contentDescription = title
                stateDescription = if (video == null) "Waiting for video" else "${(zoom * 100).toInt()} percent zoom"
                onClick(if (controls) "Hide controls" else "Show controls") { controls = !controls; true }
                customActions = listOf(
                    CustomAccessibilityAction("Zoom in") { adjust(zoom + 0.5f); true },
                    CustomAccessibilityAction("Zoom out") { adjust(zoom - 0.5f); true },
                )
            }.graphicsLayer {
                scaleX = zoom
                scaleY = zoom
                translationX = offset.x
                translationY = offset.y
            })
        if (controls) {
            Row(Modifier.fillMaxWidth().background(Dusk.mediaScrim).padding(start = 16.dp, end = 4.dp),
                verticalAlignment = Alignment.CenterVertically) {
                Text(title, Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    color = Dusk.mediaInk, style = MaterialTheme.typography.titleMedium)
                IconButton(onMinimise) { Icon(Icons.Default.FullscreenExit, "Minimise $title", tint = Dusk.mediaInk) }
            }
            Row(Modifier.align(Alignment.BottomEnd).padding(8.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (zoom > 1f) FilledIconButton({ adjust(1f) }, colors = IconButtonDefaults.filledIconButtonColors(
                    containerColor = Dusk.mediaScrim, contentColor = Dusk.mediaInk)) {
                    Icon(Icons.Default.ZoomOutMap, "Reset zoom")
                }
                Button(onStop, Modifier.heightIn(min = 48.dp), colors = ButtonDefaults.buttonColors(
                    containerColor = Dusk.dangerFill, contentColor = Dusk.onDangerFill)) { Text("Stop watching") }
            }
        }
    }
}
