package nz.ripcord

import android.view.WindowInsetsController.APPEARANCE_LIGHT_STATUS_BARS
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.Image
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.ColorFilter
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.drawscope.clipRect
import androidx.compose.ui.res.imageResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt

@Composable
fun RipcordMark(modifier: Modifier = Modifier) {
    val mark = ImageBitmap.imageResource(R.drawable.ripcord_mark)
    Image(
        bitmap = mark, contentDescription = null,
        modifier = modifier.width(76.dp).aspectRatio(mark.width.toFloat() / mark.height),
        colorFilter = ColorFilter.tint(Dusk.accent), filterQuality = FilterQuality.High,
    )
}

@Composable
fun HomeHeader(
    title: String,
    onServer: (() -> Unit)? = null,
    actions: @Composable RowScope.() -> Unit = {},
) {
    val controller = LocalActivity.current?.window?.insetsController
    DisposableEffect(controller) {
        val previous = controller?.systemBarsAppearance ?: 0
        controller?.setSystemBarsAppearance(0, APPEARANCE_LIGHT_STATUS_BARS)
        onDispose { controller?.setSystemBarsAppearance(previous, APPEARANCE_LIGHT_STATUS_BARS) }
    }

    // Keep the artwork, controls and status bar at dusk even above a light list.
    DuskTheme(dark = true, highContrast = Dusk.highContrast) {
        Row(
            Modifier.fillMaxWidth().ridge().statusBarsPadding()
                .padding(start = 16.dp, end = 12.dp, top = 10.dp, bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.weight(1f)) {
                val menu = if (onServer == null) Modifier else Modifier.clickable(
                    role = Role.Button, onClickLabel = "Open server menu", onClick = onServer,
                )
                Row(
                    menu.sizeIn(minWidth = 48.dp, minHeight = 48.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        title, Modifier.weight(1f, fill = false).semantics { heading() },
                        style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold,
                        color = Dusk.heading, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    )
                    if (onServer != null) {
                        Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, tint = Dusk.body)
                    }
                }
            }
            actions()
        }
    }
}

@Composable
private fun Modifier.ridge(): Modifier {
    val palette = Dusk
    val image = if (palette.highContrast) null else ImageBitmap.imageResource(R.drawable.dusk)
    return drawWithCache {
        // Continue under the next panel's rounded corners without adding layout height.
        val backdrop = Size(size.width, size.height + 24.dp.toPx())
        if (image == null) {
            val tint = Brush.horizontalGradient(listOf(palette.homeStart, palette.homeEnd))
            return@drawWithCache onDrawBehind { drawRect(tint, size = backdrop) }
        }

        // Same 40..660 source ridge as iOS. Pin the waterline just below the panel,
        // scaling up on wide displays so the sun never enters the crop.
        val horizon = size.height + 6.dp.toPx()
        val scale = maxOf(0.85.dp.toPx(), size.width / 620, horizon / 170)
        val origin = IntOffset((-40 * scale).roundToInt(), (horizon - 170 * scale).roundToInt())
        val extent = IntSize((image.width * scale).roundToInt(), (image.height * scale).roundToInt())
        val multiply = ColorFilter.tint(palette.duskMultiply, BlendMode.Modulate)
        val shade = Brush.horizontalGradient(
            listOf(palette.duskShade.copy(alpha = 0.5f), palette.duskShade.copy(alpha = 0f)),
            startX = origin.x.toFloat(), endX = (origin.x + extent.width).toFloat(),
        )
        onDrawBehind {
            clipRect(bottom = backdrop.height) {
                drawImage(image, dstOffset = origin, dstSize = extent, colorFilter = multiply)
                drawRect(shade, size = backdrop)
            }
        }
    }
}

@Composable
fun PageHeader(
    title: String,
    onBack: () -> Unit,
    actions: @Composable RowScope.() -> Unit = {},
) {
    TopAppBar(
        title = {
            Text(title, Modifier.semantics { heading() }, color = Dusk.heading,
                fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis)
        },
        navigationIcon = {
            IconButton(onClick = onBack) { Icon(Icons.AutoMirrored.Filled.ArrowBack, "Back") }
        },
        actions = actions,
        colors = TopAppBarDefaults.topAppBarColors(containerColor = Dusk.navigation),
        windowInsets = WindowInsets(0),
    )
}
