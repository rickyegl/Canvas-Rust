package mx.canvasinstant.app

import android.app.Activity
import android.graphics.Bitmap
import android.graphics.Color
import android.view.View
import android.view.WindowManager
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import android.os.Message
import android.webkit.*
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.nio.ByteBuffer
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

@InvokeArg
class VaultArgs {
    lateinit var op: String
    lateinit var id: String
    var value: String? = null
}

@TauriPlugin
class CanvasInterceptPlugin(private val owner: Activity) : Plugin(owner) {
    private var view: WebView? = null
    override fun load(webView: WebView) {
        view = webView
        fitSystemBars()
        val original = webView.webViewClient
        if (original !is CanvasClient) webView.webViewClient = CanvasClient(original)
    }

    // Wry installs the WebView as the activity's content before load(). Resize
    // its parent so the entire browser viewport (including fixed headers and
    // the status pill) stays clear of system UI on every origin.
    private fun fitSystemBars() {
        val window = owner.window
        val content = owner.findViewById<View>(android.R.id.content)
        window.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        content.setBackgroundColor(Color.rgb(11, 32, 59))
        WindowCompat.getInsetsController(window, content).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }
        ViewCompat.setOnApplyWindowInsetsListener(content) { container, insets ->
            // The union uses the largest inset per edge. Never add keyboard
            // height to the navigation bar or accumulate padding on rotation.
            val safe = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime()
            )
            container.setPadding(safe.left, safe.top, safe.right, safe.bottom)
            WindowInsetsCompat.CONSUMED
        }
        ViewCompat.requestApplyInsets(content)
    }

    @Command
    fun resetSession(invoke: Invoke) {
        owner.runOnUiThread {
            view?.let { (it.webViewClient as? CanvasClient)?.invalidateSession() }
            view?.clearCache(true)
            view?.clearHistory()
            WebStorage.getInstance().deleteAllData()
            val jar = CookieManager.getInstance()
            jar.removeAllCookies { jar.flush(); invoke.resolve() }
        }
    }

    // Called by native Rust only. Neither Tauri capability grants mobile plugin commands.
    @Command
    fun vault(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(VaultArgs::class.java)
            require(args.id.matches(Regex("[0-9]{1,20}")))
            val prefs = owner.getSharedPreferences("canvas.accounts", Activity.MODE_PRIVATE)
            val alias = "mx.canvasinstant.v1." + args.id
            val ks = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
            val result = JSObject()
            if (args.op == "delete") {
                if (ks.containsAlias(alias)) ks.deleteEntry(alias)
                check(prefs.edit().remove(alias).commit())
            } else {
                val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                val key = ks.getKey(alias, null) as? SecretKey ?: run {
                    require(args.op == "save")
                    val generator = KeyGenerator.getInstance("AES", "AndroidKeyStore")
                    generator.init(KeyGenParameterSpec.Builder(alias,
                        KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                        .setKeySize(256).build())
                    generator.generateKey()
                }
                when (args.op) {
                    "save" -> {
                        cipher.init(Cipher.ENCRYPT_MODE, key)
                        val encrypted = cipher.iv + cipher.doFinal(requireNotNull(args.value).toByteArray())
                        check(prefs.edit().putString(alias, Base64.encodeToString(encrypted, Base64.NO_WRAP)).commit())
                    }
                    "read" -> {
                        val data = Base64.decode(requireNotNull(prefs.getString(alias, null)), Base64.NO_WRAP)
                        cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, data, 0, 12))
                        result.put("value", String(cipher.doFinal(data, 12, data.size - 12), Charsets.UTF_8))
                    }
                    else -> error("Unknown operation")
                }
            }
            invoke.resolve(result)
        } catch (_: Exception) {
            invoke.reject("Credential storage unavailable")
        }
    }
}

// Wry is final. Delegate first so it records page lifecycle and handles IPC and assets.
class CanvasClient(private val original: WebViewClient) : WebViewClient() {
    private external fun nativeIntercept(url: String, cookie: String, headers: String, main: Boolean, moduleCheckMs: Int): ByteArray?
    private external fun nativeModulePage(source: String, target: String): Boolean
    private external fun nativePrepareReadings(page: String, cookie: String)
    private external fun nativeReadingTarget(page: String, gate: String, cookie: String): String?
    private external fun nativeLogout()
    private external fun nativeWarmMenu(page: String, cookie: String)
    private val origin = "https://experiencia21.tec.mx"
    private val courseHome = Regex("^https://experiencia21\\.tec\\.mx/courses/([0-9]+)/?$")
    private val readingContext = Regex("/courses/([0-9]+)(?:/modules|/pages/[^/]+)?/?")
    private val sessionLock = Any()
    @Volatile private var epoch = 0L
    // Only the next redirect of an observed top-level module GET is eligible.
    // No cookie, learned destination or module response is stored here.
    private data class Gate(val source: String, val generation: Long, val at: Long)
    private data class Arrival(val target: String, val generation: Long, val elapsed: Int)
    private val arrival = java.util.concurrent.atomic.AtomicReference<Arrival?>()
    private val moduleGate = java.util.concurrent.atomic.AtomicReference<Gate?>()
    private val moduleItem = Regex("/courses/[0-9]+/modules/items/[0-9]+/?")
    private val navigation = java.util.concurrent.atomic.AtomicLong()
    fun invalidateSession() {
        synchronized(sessionLock) { epoch++; moduleGate.set(null); arrival.set(null); navigation.incrementAndGet() }
    }
    private fun ordinaryRead(request: WebResourceRequest) =
        request.method == "GET" && request.requestHeaders.none { (key, value) ->
            key.lowercase() in setOf("authorization", "range", "if-range", "x-canvas-user-id") ||
                (key.equals("Sec-Fetch-Site", true) && value == "cross-site") ||
                (key.equals("Origin", true) && value != origin)
        }
    private fun session(cookie: String) = cookie.split(';').map { it.trim() }.filter {
        it.substringBefore('=') in setOf("_normandy_session", "canvas_session", "__Host-canvas_session")
    }.sorted()
    @Volatile private var canvasPage = false
    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
        val timing = if (request.isForMainFrame) arrival.getAndSet(null) else null
        if (request.isForMainFrame) {
            moduleGate.set(null)
            navigation.incrementAndGet()
        }
        original.shouldInterceptRequest(view, request)?.let { return it }
        if (request.url.scheme != "https") return null
        if (request.url.toString().startsWith("$origin/") &&
            request.url.pathSegments.any { it.equals("logout", true) }) {
            invalidateSession()
            nativeLogout()
            return null
        }
        if (request.method != "GET") return null
        val started = epoch
        val host = request.url.host ?: return null
        val local = host == "experiencia21.tec.mx"
        if (!local && !host.endsWith(".instructure.com") && host != "du11hjcvx0uqb.cloudfront.net") return null
        if (!request.isForMainFrame && !canvasPage) return null
        return try {
            val url = request.url.toString()
            // The gate can never be archived. Let WebView send it immediately,
            // without a cookie IPC, JSON serialization or Rust lookup. The
            // destination still has to pass the usual live session checks.
            if (canvasPage && local && request.isForMainFrame && !request.isRedirect &&
                moduleItem.matches(request.url.encodedPath.orEmpty()) && ordinaryRead(request) &&
                started == epoch) {
                moduleGate.set(Gate(url, started, android.os.SystemClock.elapsedRealtime()))
                return null
            }
            val cookie = if (local) CookieManager.getInstance().getCookie(url).orEmpty() else ""
            if (local && request.isForMainFrame && cookie.isNotEmpty() &&
                request.requestHeaders.keys.none { it.equals("Authorization", true) }) {
                courseHome.matchEntire(url)?.let {
                    val tabs = "https://experiencia21.tec.mx/api/v1/courses/${it.groupValues[1]}/tabs"
                    val jar = CookieManager.getInstance().getCookie(tabs)
                    if (!jar.isNullOrEmpty()) nativeWarmMenu(url, jar)
                }
            }
            val data = nativeIntercept(url, cookie, JSONObject(request.requestHeaders).toString(),
                request.isForMainFrame, timing?.takeIf {
                    it.generation == started && it.target == url
                }?.elapsed ?: -1) ?: return null
            if (started != epoch) return null
            val n = ByteBuffer.wrap(data).int
            require(n in 1..(data.size - 4))
            val envelope = JSONObject(String(data, 4, n, Charsets.UTF_8))
            val json = envelope.getJSONObject("headers")
            val updates = envelope.getJSONArray("cookies")
            val headers = json.keys().asSequence().associateWith { json.getString(it) }
            val type = headers.getValue("content-type")
            val mime = type.substringBefore(';').trim()
            val charset = if (mime.startsWith("text/") || mime.contains("json") || mime.contains("javascript"))
                type.substringAfter("charset=", "UTF-8").substringBefore(';').trim() else null
            // Fresh response only. Never combine headers with commas.
            if (updates.length() > 0 && url.startsWith("$origin/")) {
                synchronized(sessionLock) {
                    if (started != epoch) return null
                    val jar = CookieManager.getInstance()
                    if (session(jar.getCookie(url).orEmpty()) == session(cookie)) {
                        for (i in 0 until updates.length()) jar.setCookie(url, updates.getString(i))
                    }
                }
            }
            // Use cookies scoped to the API, after applying any foreground rotation.
            // Only the metadata request runs in the background. No lesson prefetch.
            if (local && request.isForMainFrame && ordinaryRead(request)) {
                readingContext.matchEntire(request.url.encodedPath.orEmpty())?.let {
                    val api = "$origin/api/v1/courses/${it.groupValues[1]}/modules"
                    val jar = CookieManager.getInstance().getCookie(api)
                    if (!jar.isNullOrEmpty() && started == epoch) nativePrepareReadings(url, jar)
                }
            }
            WebResourceResponse(mime, charset, 200, "OK", headers,
                ByteArrayInputStream(data, 4 + n, data.size - 4 - n))
        } catch (_: Exception) { null }
    }

    override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
        canvasPage = url.startsWith("https://experiencia21.tec.mx/")
        original.onPageStarted(view, url, favicon)
    }
    override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest): Boolean {
        if (!r.isForMainFrame) return original.shouldOverrideUrlLoading(v, r)
        val ticket = navigation.incrementAndGet()
        val gate = moduleGate.getAndSet(null)
        if (original.shouldOverrideUrlLoading(v, r)) return true
        // Only an actual top-frame user gesture can take the shortcut.
        // The original WebView client retains first refusal on every link.
        if (canvasPage && !r.isRedirect && r.hasGesture() && ordinaryRead(r) &&
            moduleItem.matches(r.url.encodedPath.orEmpty()) && r.url.toString().startsWith("$origin/")) {
            val page = v.url ?: return false
            val generation = epoch
            val link = r.url.toString()
            val cookie = CookieManager.getInstance().getCookie(link) ?: return false
            val target = nativeReadingTarget(page, link, cookie) ?: return false
            return v.post {
                if (ticket == navigation.get() && generation == epoch && v.isAttachedToWindow && v.url == page) {
                    // -2 distinguishes a prepared link from a timed redirect or ordinary GET.
                    arrival.set(Arrival(target, generation, -2))
                    v.loadUrl(target)
                }
            }
        }
        if (gate == null || !r.isRedirect || !ordinaryRead(r) || gate.generation != epoch) return false
        val elapsed = android.os.SystemClock.elapsedRealtime() - gate.at
        if (elapsed !in 0L..30000L) return false
        val target = r.url.toString()
        if (!nativeModulePage(gate.source, target)) return false
        // Android only intercepts the first URL of a redirect chain. Cancel
        // before following this hop, then start the approved page GET as its
        // own navigation. Never repeat the gate or forward its headers.
        return v.post {
            if (ticket == navigation.get() && gate.generation == epoch && v.isAttachedToWindow) {
                arrival.set(Arrival(target, gate.generation, elapsed.toInt()))
                v.loadUrl(target)
            }
        }
    }
    override fun doUpdateVisitedHistory(v: WebView, url: String, reload: Boolean) = original.doUpdateVisitedHistory(v, url, reload)
    override fun onPageFinished(v: WebView, url: String) = original.onPageFinished(v, url)
    override fun onReceivedError(v: WebView, r: WebResourceRequest, e: WebResourceError) = original.onReceivedError(v, r, e)
    override fun onPageCommitVisible(v: WebView, url: String) = original.onPageCommitVisible(v, url)
    override fun onLoadResource(v: WebView, url: String) = original.onLoadResource(v, url)
    override fun onReceivedHttpError(v: WebView, r: WebResourceRequest, e: WebResourceResponse) = original.onReceivedHttpError(v, r, e)
    override fun onReceivedSslError(v: WebView, h: SslErrorHandler, e: android.net.http.SslError) = original.onReceivedSslError(v, h, e)
    override fun onReceivedClientCertRequest(v: WebView, r: ClientCertRequest) = original.onReceivedClientCertRequest(v, r)
    override fun onReceivedHttpAuthRequest(v: WebView, h: HttpAuthHandler, host: String, realm: String) = original.onReceivedHttpAuthRequest(v, h, host, realm)
    override fun onFormResubmission(v: WebView, cancel: Message, resend: Message) = original.onFormResubmission(v, cancel, resend)
    override fun onRenderProcessGone(v: WebView, d: RenderProcessGoneDetail) = original.onRenderProcessGone(v,d)
    override fun onScaleChanged(v: WebView, old: Float, new: Float) = original.onScaleChanged(v, old, new)
    override fun onReceivedLoginRequest(v: WebView, realm: String, account: String?, args: String) = original.onReceivedLoginRequest(v,realm,account,args)
    override fun shouldOverrideKeyEvent(v: WebView, e: android.view.KeyEvent) = original.shouldOverrideKeyEvent(v,e)
    override fun onUnhandledKeyEvent(v: WebView, e: android.view.KeyEvent) = original.onUnhandledKeyEvent(v,e)
    @android.annotation.TargetApi(27)
    override fun onSafeBrowsingHit(v: WebView, r: WebResourceRequest, t: Int, cb: SafeBrowsingResponse) = original.onSafeBrowsingHit(v,r,t,cb)
}
