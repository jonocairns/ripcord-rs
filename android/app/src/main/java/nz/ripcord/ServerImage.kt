package nz.ripcord

import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.util.LruCache
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.produceState
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.URL
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.ripcord.serverOrigin

private val imageCache = object : LruCache<String, Bitmap>(16 * 1024 * 1024) {
    override fun sizeOf(key: String, value: Bitmap) = value.allocationByteCount
}
private val imageIO = Dispatchers.IO.limitedParallelism(4)
private const val MAX_PROFILE_BYTES = 20 * 1024 * 1024

/** Public server assets only. Signed-in attachments go through Client.downloadAttachment. */
@Composable
fun ServerImage(
    url: String,
    description: String?,
    modifier: Modifier = Modifier,
    contentScale: ContentScale = ContentScale.Crop,
    overlay: @Composable BoxScope.() -> Unit = {},
) {
    val context = LocalContext.current
    // Forget the previous bitmap immediately when a reused row changes identity.
    val bitmap by key(url) {
        produceState(imageCache.get(url)) {
            if (value == null) value = loadImage(url, context)
        }
    }
    val image = bitmap ?: return
    Box(modifier) {
        Image(image.asImageBitmap(), description, Modifier.fillMaxSize(), contentScale = contentScale)
        overlay()
    }
}

private suspend fun loadImage(address: String, context: Context): Bitmap? = withContext(imageIO) {
    imageCache.get(address)?.let { return@withContext it }
    try {
        val url = URL(address)
        val origin = "${url.protocol}://${url.authority}"
        if (serverOrigin(origin) != origin) return@withContext null
        // Only previews span the message column. Keep avatars and emoji small in long lists.
        val limit = if (url.path == "/preview-image") 780 else 256
        val connection = url.openConnection() as HttpURLConnection
        val file = File.createTempFile("public-image", null, context.cacheDir)
        try {
            connection.instanceFollowRedirects = false
            connection.connectTimeout = 10_000
            connection.readTimeout = 10_000
            if (connection.responseCode != 200 || connection.contentLengthLong > MAX_PROFILE_BYTES) {
                return@withContext null
            }
            // Stream to disk so even a full-sized profile photo only needs thumbnail memory.
            connection.inputStream.use { input ->
                file.outputStream().use { output ->
                    val buffer = ByteArray(64 * 1024)
                    var remaining = MAX_PROFILE_BYTES
                    while (true) {
                        ensureActive()
                        val count = input.read(buffer)
                        if (count == -1) break
                        remaining -= count
                        if (remaining < 0) return@withContext null
                        output.write(buffer, 0, count)
                    }
                }
            }
            ensureActive()
            decodeChatImage(ImageDecoder.createSource(file), limit).also { imageCache.put(address, it) }
        } finally {
            file.delete()
            connection.disconnect()
        }
    } catch (_: IOException) {
        null
    }
}
