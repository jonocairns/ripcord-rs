package nz.ripcord

import android.net.Uri
import androidx.annotation.OptIn
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import androidx.lifecycle.compose.LifecycleResumeEffect
import androidx.media3.common.AudioAttributes
import androidx.media3.common.C
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSourceException
import androidx.media3.datasource.DataSpec
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.ProgressiveMediaSource
import androidx.media3.exoplayer.upstream.DefaultLoadErrorHandlingPolicy
import androidx.media3.ui.PlayerView
import java.io.ByteArrayInputStream
import java.io.IOException
import java.io.InterruptedIOException
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.runBlocking
import uniffi.ripcord.Client
import uniffi.ripcord.FileRef

internal val playableAttachments = setOf(
    "video/mp4", "video/x-m4v", "video/quicktime", "video/webm", "video/x-matroska",
    "audio/mp4", "audio/m4a", "audio/x-m4a", "audio/aac", "audio/mpeg", "audio/wav",
    "audio/x-wav", "audio/flac", "audio/x-flac", "audio/ogg", "audio/webm",
)

// One page per open range. A seek discards the old page, even within the same file.
@OptIn(UnstableApi::class)
internal class AttachmentRange(
    private var position: Long,
    private var remaining: Long,
    private val fetch: suspend (Long, UInt) -> ByteArray,
) {
    private var page = ByteArrayInputStream(byteArrayOf())

    fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (length == 0) return 0
        if (remaining == 0L) return C.RESULT_END_OF_INPUT
        if (page.available() == 0) {
            val count = minOf(remaining, 256 * 1024L).toInt()
            // Media3 interrupts its loader thread on cancel/seek. runBlocking propagates
            // that interruption to the suspended UniFFI call, freeing its Rust future.
            val bytes = try {
                runBlocking { fetch(position, count.toUInt()) }
            } catch (_: InterruptedException) {
                throw InterruptedIOException()
            } catch (_: Exception) {
                // Never put a transport exception (or its URL) into player logs.
                throw IOException("Could not read the attachment")
            }
            if (bytes.size != count) throw IOException("Incomplete attachment range")
            page = bytes.inputStream()
        }
        val copied = page.read(buffer, offset, length)
        position += copied
        remaining -= copied
        return copied
    }
}

@OptIn(UnstableApi::class)
private class AttachmentSource(
    private val size: Long,
    private val fetch: suspend (Long, UInt) -> ByteArray,
) : BaseDataSource(true) {
    private var range: AttachmentRange? = null
    private var identifier: Uri? = null

    override fun getUri() = identifier

    override fun open(dataSpec: DataSpec): Long {
        transferInitializing(dataSpec)
        if (dataSpec.position !in 0..size) {
            throw DataSourceException(PlaybackException.ERROR_CODE_IO_READ_POSITION_OUT_OF_RANGE)
        }
        val available = size - dataSpec.position
        val requested = if (dataSpec.length == C.LENGTH_UNSET.toLong()) available else dataSpec.length
        range = AttachmentRange(dataSpec.position, minOf(available, requested), fetch)
        identifier = dataSpec.uri
        transferStarted(dataSpec)
        return requested
    }

    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        val count = checkNotNull(range).read(buffer, offset, length)
        if (count > 0) bytesTransferred(count)
        return count
    }

    override fun close() {
        if (range == null) return
        range = null
        identifier = null
        transferEnded()
    }
}

@OptIn(UnstableApi::class)
@Composable
internal fun AttachmentPlayer(client: Client, file: FileRef, onFailure: () -> Unit) {
    var position by remember { mutableLongStateOf(0L) }
    var play by remember { mutableStateOf(true) }
    val started = remember { AtomicBoolean() }
    val context = LocalContext.current
    val view = remember(context) {
        PlayerView(context).apply {
            setEnableComposeSurfaceSyncWorkaround(true)
            setShowBuffering(PlayerView.SHOW_BUFFERING_ALWAYS)
            // PlayerView would decode embedded album art at its original resolution.
            artworkDisplayMode = PlayerView.ARTWORK_DISPLAY_MODE_OFF
            if (file.mimeType.startsWith("audio/")) {
                controllerShowTimeoutMs = 0
                controllerHideOnTouch = false
            }
        }
    }
    AndroidView(factory = { view }, modifier = Modifier.fillMaxSize())
    LifecycleResumeEffect(view) {
        // Progressive only: no network fallback, playlists, server URLs or tokens in Media3.
        val factory = ProgressiveMediaSource.Factory {
            AttachmentSource(file.size) { offset, count ->
                val bytes = client.readAttachmentRange(file, offset, count)
                if (started.compareAndSet(false, true)) client.attachmentStreamStarted()
                bytes
            }
        }.setLoadErrorHandlingPolicy(DefaultLoadErrorHandlingPolicy(0))
        val player = ExoPlayer.Builder(context, factory)
            .setLoadControl(DefaultLoadControl.Builder().setBufferDurationsMs(3000, 5000, 500, 1000).build())
            .setAudioAttributes(AudioAttributes.DEFAULT, true)
            .setHandleAudioBecomingNoisy(true)
            .build()
        view.player = player
        player.addListener(object : Player.Listener {
            override fun onPlayerError(error: PlaybackException) = onFailure()
        })
        player.setMediaItem(MediaItem.fromUri("ripcord-media://attachment/${file.id}"), position)
        player.playWhenReady = play
        player.prepare()
        onPauseOrDispose {
            position = player.currentPosition
            play = player.playWhenReady
            view.player = null
            player.release()
        }
    }
}
