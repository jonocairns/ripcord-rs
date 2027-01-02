package uniffi.ripcord

import android.app.Application

/** Call from Application.onCreate before opening any Rust connections. */
object AndroidVerifier {
    fun init(application: Application) {
        System.loadLibrary("ripcord_ffi")
        nativeInit(application)
    }

    private external fun nativeInit(application: Application)
}
