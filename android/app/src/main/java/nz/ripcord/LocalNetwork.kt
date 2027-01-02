package nz.ripcord

import android.Manifest.permission.ACCESS_LOCAL_NETWORK
import android.content.Context
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.net.toUri
import java.net.Inet6Address
import java.net.InetAddress
import java.net.UnknownHostException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

internal fun Context.hasLocalAccess() = Build.VERSION.SDK_INT < 37 ||
    checkSelfPermission(ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED

// Android 17 also gates native TCP sockets and .local lookups. Split DNS can
// resolve an ordinary HTTPS domain to a private address on the user's Wi-Fi.
internal suspend fun Context.needsLocalAccess(origin: String): Boolean {
    if (hasLocalAccess()) return false
    val host = origin.toUri().host ?: return false
    if (host.trimEnd('.').endsWith(".local", ignoreCase = true)) return true
    return withContext(Dispatchers.IO) {
        try {
            InetAddress.getAllByName(host).any { it.isLocalServer() }
        } catch (_: UnknownHostException) {
            false // Offline or misspelled public servers don't warrant a permission prompt.
        }
    }
}

internal fun InetAddress.isLocalServer() = isSiteLocalAddress || isLinkLocalAddress ||
    (this is Inet6Address && (address[0].toInt() and 0xfe) == 0xfc) // Unique local IPv6 (fc00::/7).
