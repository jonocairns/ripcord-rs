package nz.ripcord

import android.content.Context
import android.media.AudioAttributes
import android.media.SoundPool
import android.system.Os
import java.io.FileOutputStream
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import uniffi.ripcord.Sound
import uniffi.ripcord.soundData

// One bounded pool per process. SoundPool duplicates the descriptor and decodes
// asynchronously; never write the MP3s that are already in the core to disk.
internal object InteractionSounds {
    private val pool = SoundPool.Builder()
        .setMaxStreams(4)
        .setAudioAttributes(AudioAttributes.Builder()
            .setUsage(AudioAttributes.USAGE_ASSISTANCE_SONIFICATION)
            .setContentType(AudioAttributes.CONTENT_TYPE_SONIFICATION)
            .build())
        .build()

    private var samples = emptyMap<Sound, Int>()

    fun prepare(scope: CoroutineScope) {
        if (samples.isNotEmpty()) return
        scope.launch {
            samples = kotlinx.coroutines.withContext(Dispatchers.IO) {
                Sound.entries.associateWith { sound ->
                    val bytes = soundData(sound)
                    runCatching {
                        val fd = Os.memfd_create("ripcord-cue", 0)
                        try {
                            FileOutputStream(fd).use { it.write(bytes) }
                            pool.load(fd, 0, bytes.size.toLong(), 1)
                        } finally {
                            Os.close(fd)
                        }
                    }.getOrDefault(0)
                }
            }
        }
    }

    fun play(sound: Sound) {
        val id = samples[sound] ?: return
        if (id != 0) pool.play(id, 0.8f, 0.8f, 1, 0, 1f)
    }
}

fun Session.playSound(sound: Sound) {
    val preferences = application.getSharedPreferences("ripcord", Context.MODE_PRIVATE)
    if (preferences.getBoolean("soundEffects", true)) InteractionSounds.play(sound)
}
