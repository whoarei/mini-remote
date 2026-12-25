package org.miniremote

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import kotlinx.coroutines.delay
import java.net.Inet4Address

/** Short, foreground-only NSD pass. Resolve serially for Android 10. No TXT is trusted. */
@Suppress("DEPRECATION")
internal class LanDiscovery(private val nsd: NsdManager) : NsdManager.DiscoveryListener {
    private val pending = ArrayDeque<NsdServiceInfo>()
    private val seen = mutableSetOf<String>()
    private val results = linkedSetOf<String>()
    private var stopped = false
    private var resolving = false

    @Synchronized override fun onServiceFound(service: NsdServiceInfo) {
        if (stopped || seen.size >= 24 || !service.serviceName.startsWith("mini-") ||
            !seen.add(service.serviceName)) return
        pending.addLast(service)
        next()
    }
    @Synchronized override fun onServiceLost(service: NsdServiceInfo) {
        seen.remove(service.serviceName)
        pending.removeAll { it.serviceName == service.serviceName }
    }
    @Synchronized private fun next() {
        if (stopped || resolving || pending.isEmpty()) return
        val service = pending.removeFirst()
        resolving = true
        try {
            nsd.resolveService(service, object : NsdManager.ResolveListener {
                override fun onServiceResolved(info: NsdServiceInfo) = complete(info)
                override fun onResolveFailed(info: NsdServiceInfo, code: Int) = complete(null)
            })
        } catch (_: RuntimeException) { complete(null) }
    }
    @Synchronized private fun complete(info: NsdServiceInfo?) {
        if (stopped) return
        if (info != null && info.serviceName in seen && info.port in listOf(0,47321)) {
            val hosts = if (Build.VERSION.SDK_INT >= 34) info.hostAddresses else listOfNotNull(info.host)
            for (ip in hosts.filterIsInstance<Inet4Address>()) {
                if (results.size < 16) ip.hostAddress?.let(results::add)
            }
        }
        resolving = false
        next()
    }
    override fun onDiscoveryStarted(type: String) = Unit
    override fun onDiscoveryStopped(type: String) = Unit
    override fun onStartDiscoveryFailed(type: String, code: Int) = Unit
    override fun onStopDiscoveryFailed(type: String, code: Int) = Unit

    companion object {
        suspend fun hints(context: Context): List<String> {
            val nsd = context.getSystemService(NsdManager::class.java) ?: return emptyList()
            val scan = LanDiscovery(nsd)
            try { nsd.discoverServices("_miniremote._tcp.", NsdManager.PROTOCOL_DNS_SD, scan) }
            catch (_: RuntimeException) { return emptyList() }
            try { delay(1250) } finally {
                synchronized(scan) { scan.stopped = true; scan.pending.clear() }
                runCatching { nsd.stopServiceDiscovery(scan) }
            }
            return synchronized(scan) { scan.results.toList() }
        }
    }
}
