package nz.ripcord

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

private val grapheme = Regex("\\X")

@Composable
fun MemberAvatar(
    name: String,
    userId: Long,
    imageUrl: String? = null,
    modifier: Modifier = Modifier,
    size: Dp = 40.dp,
) {
    val initials = remember(name) {
        name.splitToSequence(' ').filter { it.isNotEmpty() }.take(2)
            .joinToString("") { grapheme.find(it)!!.value }.uppercase()
    }
    Box(
        modifier.size(size).clip(CircleShape).background(Dusk.avatarColor(userId)).clearAndSetSemantics {},
        contentAlignment = Alignment.Center,
    ) {
        // A decorative monogram scales with the circle. The name alongside it uses system text size.
        val inkSize = with(LocalDensity.current) { (size * 0.34f).toSp() }
        Text(initials, color = Dusk.avatarInk, fontWeight = FontWeight.Bold,
            fontSize = inkSize, lineHeight = inkSize * 1.2f, maxLines = 1)
        if (imageUrl != null) ServerImage(imageUrl, null, Modifier.matchParentSize())
    }
}
