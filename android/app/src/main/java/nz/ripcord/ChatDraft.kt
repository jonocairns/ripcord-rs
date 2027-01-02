package nz.ripcord

import android.graphics.Bitmap
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import uniffi.ripcord.ClientState
import uniffi.ripcord.Message
import uniffi.ripcord.TempFile

/** The session keeps drafts, never the history or its attachment credentials. */
class ChatDrafts {
    private val values = mutableStateMapOf<ChatDestination, ChatDraft>()

    internal operator fun get(destination: ChatDestination) = values.getOrPut(destination) { ChatDraft() }

    fun retain(state: ClientState) {
        values.keys.removeAll { !it.available(state) }
    }
}

internal data class PendingPhoto(val file: TempFile, val preview: Bitmap, val uploadedAt: Long) {
    // The server deletes unclaimed uploads after five minutes. Leave time for the send.
    fun expired(now: Long) = now - uploadedAt >= 270_000L
}

internal class ChatDraft {
    private var text by mutableStateOf(TextFieldValue())
    private var editText by mutableStateOf(TextFieldValue())
    var editing by mutableStateOf<Long?>(null)
        private set
    var photos by mutableStateOf(emptyList<PendingPhoto>())
        private set
    var uploading by mutableStateOf(0)
    var sending by mutableStateOf(false)
    var error by mutableStateOf<String?>(null)
    private var revision by mutableStateOf(0L)
    private var retryRevision by mutableStateOf<Long?>(null)
    val retry get() = revision == retryRevision

    var input: TextFieldValue
        get() = if (editing == null) text else editText
        set(value) {
            if (value.text != input.text) revision++
            if (editing == null) text = value else editText = value
        }

    fun edit(message: Message?) {
        revision++
        editing = message?.id
        val content = message?.content.orEmpty()
        editText = TextFieldValue(content, TextRange(content.length))
    }

    fun add(photo: PendingPhoto) {
        photos = photos + photo
        if (editing == null) revision++
    }

    fun remove(ids: List<String>) {
        photos = photos.filterNot { it.file.id in ids }
        if (editing == null) revision++
    }

    // Snapshot the operation before suspending. The user can keep typing, switch to an edit,
    // or navigate away and back while the request is in flight.
    data class Submission(val revision: Long, val edit: Long?, val text: String, val files: List<String>)

    fun begin(now: Long): Submission? {
        if (sending || (editing == null && uploading > 0)) return null
        val pending = if (editing == null) photos else emptyList()
        if (input.text.isBlank() && pending.isEmpty()) return null
        val expired = pending.filter { it.expired(now) }
        if (expired.isNotEmpty()) {
            remove(expired.map { it.file.id })
            error = EXPIRED
            return null
        }
        retryRevision = null
        sending = true
        return Submission(revision, editing, input.text, pending.map { it.file.id })
    }

    fun sent(submission: Submission) {
        sending = false
        if (submission.edit != null) {
            if (revision == submission.revision) edit(null)
        } else {
            if (text.text == submission.text) text = TextFieldValue()
            if (submission.files.isNotEmpty()) remove(submission.files)
        }
    }

    fun failed(submission: Submission, reason: String, retryable: Boolean) {
        sending = false
        if (retryable) retryRevision = submission.revision
        error = reason
    }

    companion object {
        const val EXPIRED = "The photo waited too long to be sent. Attach the photo again."
    }
}
