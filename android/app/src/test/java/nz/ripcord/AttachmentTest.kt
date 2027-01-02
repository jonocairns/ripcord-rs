package nz.ripcord

import java.io.File
import java.io.IOException
import java.io.InterruptedIOException
import java.util.concurrent.CountDownLatch
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import uniffi.ripcord.FileRef

class AttachmentTest {
    @get:Rule val cache = TemporaryFolder()

    @Test fun onlyPositiveImagesUpToEightMiBAutomaticallyDownload() {
        val image = FileRef(1, "stored", "photo.png", "image/png", 1, null)
        assertFalse(image.copy(size = -1).canAutoPreviewImage)
        assertFalse(image.copy(size = 0).canAutoPreviewImage)
        assertTrue(image.canAutoPreviewImage)
        assertTrue(image.copy(size = 8_388_608).canAutoPreviewImage)
        assertFalse(image.copy(size = 8_388_609).canAutoPreviewImage)
        assertFalse(image.copy(mimeType = "text/plain").canAutoPreviewImage)
    }

    @Test fun readsFromTheSeekPositionInBoundedPagesAndStopsAtTheEnd() {
        val start = 3_000_000_123L
        val page = 256 * 1024
        val requests = mutableListOf<Pair<Long, UInt>>()
        val range = AttachmentRange(start, page + 3L) { offset, count ->
            requests.add(offset to count)
            ByteArray(count.toInt()) { (offset + it).toByte() }
        }
        val output = ByteArray(page + 8)
        assertEquals(0, range.read(output, 0, 0))
        assertEquals(7, range.read(output, 1, 7))
        assertEquals(page - 7, range.read(output, 8, page))
        assertEquals(3, range.read(output, page + 1, 7))
        assertEquals(-1, range.read(output, 0, 1))
        assertEquals(listOf(start to 262144u, start + page to 3u), requests)
        val expected = ByteArray(output.size)
        for (i in 1..page + 3) expected[i] = (start + i - 1).toByte()
        assertArrayEquals(expected, output)
    }

    @Test fun neverPassesShortOrDeniedRangesOrTransportDetailsToThePlayer() {
        val short = AttachmentRange(5, 2) { _, _ -> byteArrayOf(1) }
        val denied = AttachmentRange(5, 2) { _, _ -> error("sensitive URL") }
        for (source in listOf(short, denied)) {
            val output = byteArrayOf(3, 4)
            val failure = assertThrows(IOException::class.java) { source.read(output, 0, 2) }
            assertFalse(failure.toString().contains("sensitive URL"))
            assertNull(failure.cause)
            assertArrayEquals(byteArrayOf(3, 4), output)
        }
    }

    @Test fun interruptingTheLoaderCancelsAnInFlightRead() {
        val reading = CountDownLatch(1)
        val cancelled = CountDownLatch(1)
        val range = AttachmentRange(0, 10) { _, _ ->
            try {
                reading.countDown()
                awaitCancellation()
            } finally {
                cancelled.countDown()
            }
        }
        val task = FutureTask { assertThrows(InterruptedIOException::class.java) { range.read(ByteArray(5), 0, 5) } }
        val loader = Thread(task).apply { isDaemon = true; start() }
        assertTrue(reading.await(5, TimeUnit.SECONDS))
        loader.interrupt()
        task.get(5, TimeUnit.SECONDS)
        assertTrue(cancelled.await(5, TimeUnit.SECONDS))
    }

    @Test fun onlyCompleteFreshDownloadsReachTheViewerAndCopiesAreRemoved() {
        val first = runBlocking {
            withAttachmentFile(cache.root, 3, { File(it).writeText("one") }) { file ->
                assertEquals("one", file.readText())
                file
            }
        }
        assertFalse(first.exists())
        assertThrows(IOException::class.java) {
            runBlocking {
                withAttachmentFile(cache.root, 3, { File(it).writeText("tw") }) { error("Incomplete preview") }
            }
        }
        assertTrue(File(cache.root, "attachments").listFiles()!!.isEmpty())
    }

    @Test fun cancellationRemovesPartialDownloads() = runBlocking {
        val partial = CompletableDeferred<File>()
        val transfer = launch {
            withAttachmentFile(cache.root, 8, {
                val local = File(it)
                local.writeText("part")
                partial.complete(local)
                awaitCancellation()
            }) { error("Cancelled download reached viewer") }
        }
        val local = partial.await()
        transfer.cancelAndJoin()
        assertFalse(local.exists())
    }

    @Test fun filenamesCannotSupplyPathsOrDisguiseExtensions() {
        assertEquals("notes.txt", attachmentName("../../dir\\notes\u0000.txt"))
        assertEquals("attachment", attachmentName("foo/.."))
        assertEquals("file.exe", attachmentName("file\u202e.exe"))
    }

    @Test fun boundsPhotosWithoutUpscalingOrLosingTheShortEdge() {
        assertEquals(1536 to 2048, scaledSize(3000, 4000, 2048))
        assertEquals(780 to 390, scaledSize(5120, 2560, 780))
        assertEquals(192 to 1, scaledSize(Int.MAX_VALUE, 1, 192))
        assertEquals(80 to 48, scaledSize(80, 48, 192))
    }
}
