package nz.ripcord

import android.content.ContentValues
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ColorSpace
import android.graphics.ImageDecoder
import android.net.Uri
import android.provider.MediaStore
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.ripcord.Client
import uniffi.ripcord.FileRef

private val attachmentIO = Dispatchers.IO.limitedParallelism(2)

internal fun scaledSize(width: Int, height: Int, limit: Int): Pair<Int, Int> {
    val longest = maxOf(width, height)
    if (longest <= limit) return width to height
    fun scale(side: Int) = (side.toLong() * limit / longest).toInt().coerceAtLeast(1)
    return scale(width) to scale(height)
}

// ImageDecoder applies EXIF orientation. Request the small bitmap before decoding pixels.
internal fun decodeChatImage(source: ImageDecoder.Source, limit: Int): Bitmap =
    ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
        // Some codecs need an intermediate raster even for a small target.
        if (info.size.width.toLong() * info.size.height > 256_000_000L) throw IOException()
        val (width, height) = scaledSize(info.size.width, info.size.height, limit)
        decoder.setTargetSize(width, height)
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        decoder.setTargetColorSpace(ColorSpace.get(ColorSpace.Named.SRGB))
    }

suspend fun prepareChatPhoto(context: Context, uri: Uri): Pair<ByteArray, Bitmap> =
    withContext(attachmentIO) {
        val photo = decodeChatImage(ImageDecoder.createSource(context.contentResolver, uri), 2048)
        ensureActive()
        // Re-encode pixels only: never upload the picker file or its location metadata.
        val output = ByteArrayOutputStream()
        if (!photo.compress(Bitmap.CompressFormat.JPEG, 85, output)) throw IOException()
        ensureActive()
        val (width, height) = scaledSize(photo.width, photo.height, 192)
        output.toByteArray() to Bitmap.createScaledBitmap(photo, width, height, true)
    }

// Rust opens with create_new. Neither the stored name nor a user-supplied name is a local path.
internal suspend fun <T> withAttachmentFile(
    cacheDir: File,
    size: Long,
    download: suspend (String) -> Unit,
    use: suspend (File) -> T,
): T = withContext(attachmentIO) {
    val directory = File(cacheDir, "attachments")
    directory.mkdirs()
    val local = File(directory, UUID.randomUUID().toString())
    try {
        download(local.path)
        ensureActive()
        if (!local.isFile || local.length() != size) throw IOException()
        use(local)
    } finally {
        local.delete()
    }
}

internal suspend fun <T> Client.withAttachment(context: Context, file: FileRef, use: suspend (File) -> T): T =
    withAttachmentFile(context.cacheDir, file.size, { downloadAttachment(file, it) }, use)

internal fun attachmentName(name: String): String = name.substringAfterLast('/').substringAfterLast('\\')
    .filterNot { it.isISOControl() || it.category == CharCategory.FORMAT }
    .trim().trim('.').ifBlank { "attachment" }

// Publish to Downloads only after the copy completes. No storage permission or writable grant.
internal suspend fun saveAttachment(context: Context, file: FileRef, local: File) {
    val resolver = context.contentResolver
    val values = ContentValues().apply {
        put(MediaStore.Downloads.DISPLAY_NAME, attachmentName(file.originalName))
        put(MediaStore.Downloads.MIME_TYPE, file.mimeType)
        put(MediaStore.Downloads.IS_PENDING, 1)
    }
    val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values) ?: throw IOException()
    try {
        local.inputStream().use { input ->
            val stream = resolver.openOutputStream(uri) ?: throw IOException()
            stream.use { output ->
                val buffer = ByteArray(64 * 1024)
                while (true) {
                    currentCoroutineContext().ensureActive()
                    val count = input.read(buffer)
                    if (count == -1) break
                    output.write(buffer, 0, count)
                }
            }
        }
        currentCoroutineContext().ensureActive()
        values.clear()
        values.put(MediaStore.Downloads.IS_PENDING, 0)
        if (resolver.update(uri, values, null, null) != 1) throw IOException()
    } catch (failure: Exception) {
        resolver.delete(uri, null, null)
        throw failure
    }
}
