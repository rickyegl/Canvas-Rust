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
import android.os.CancellationSignal
import android.os.SystemClock
import androidx.core.content.ContextCompat
import androidx.webkit.OutcomeReceiverCompat
import androidx.webkit.PrefetchException
import androidx.webkit.Profile
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.util.concurrent.ConcurrentHashMap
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
import java.util.concurrent.CompletableFuture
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
            view?.let { (it.webViewClient as? CanvasClient)?.clearWarmPages(it) }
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
    private external fun nativeIntercept(url: String, cookie: String, headers: String, main: Boolean): ByteArray?
    private external fun nativePageDecision(calendar: Boolean, archive: Boolean, state: Int)
    private external fun nativeWarmMenu(page: String, cookie: String)
    private external fun nativeWarmNavigation(page: String, target: String, cookie: String, userAgent: String, language: String)
    private val origin = "https://experiencia21.tec.mx"
    private val courseHome = Regex("^https://experiencia21\\.tec\\.mx/courses/([0-9]+)/?$")
    // Codes shared with Diagnostics::page_decision. A successful callback
    // is readiness only. Chromium decides whether it can reuse the response.
    private enum class Warm(val code: Int) { Cold(0), Pending(1), Ready(2), Declined(3), Unsupported(4), Expired(5) }
    private class Attempt {
        val started = SystemClock.elapsedRealtime()
        val cancel = CancellationSignal()
        @Volatile var state = Warm.Pending
        fun status() = if (SystemClock.elapsedRealtime() - started >= 60_000) Warm.Expired else state
    }
    private val attempts = ConcurrentHashMap<String, Attempt>()
    @Volatile private var navigation = 0L
    private val sessionNames = setOf("_normandy_session", "canvas_session", "__Host-canvas_session")
    private fun signedIn(cookie: String) = cookie.split(';').any {
        it.substringBefore('=').trim() in sessionNames && it.substringAfter('=', "").isNotBlank()
    }

    @Suppress("UnsafeOptInUsageError")
    private fun profile(view: WebView): Profile? {
        if (!WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE) ||
            !WebViewFeature.isFeatureSupported(WebViewFeature.PROFILE_URL_PREFETCH)) return null
        return WebViewCompat.getProfile(view)
    }

    @Suppress("UnsafeOptInUsageError")
    fun clearWarmPages(view: WebView) {
        navigation++
        val pending = attempts.values.toList()
        attempts.clear()
        pending.forEach { it.cancel.cancel() }
        if (pending.isEmpty()) return
        try {
            val web = profile(view) ?: return
            for (target in listOf("/", "/calendar")) {
                web.clearPrefetchAsync(origin + target, ContextCompat.getMainExecutor(view.context),
                    object : OutcomeReceiverCompat<Void, PrefetchException> {
                        override fun onResult(result: Void?) {}
                        override fun onError(error: PrefetchException) {}
                    })
            }
        } catch (_: RuntimeException) { /* provider no longer supports prefetch */ }
    }

    @Suppress("UnsafeOptInUsageError")
    private fun prefetch(view: WebView, url: String, fallback: () -> Unit) {
        val previous = attempts[url]
        if (previous?.status() in listOf(Warm.Ready, Warm.Pending)) return
        previous?.cancel?.cancel()
        val attempt = Attempt()
        attempts[url] = attempt
        try {
            val web = profile(view)
            if (web != null) {
                web.prefetchUrlAsync(url, attempt.cancel, ContextCompat.getMainExecutor(view.context),
                    object : OutcomeReceiverCompat<Void, PrefetchException> {
                        override fun onResult(result: Void?) { attempt.state = Warm.Ready }
                        override fun onError(error: PrefetchException) {
                            attempt.state = Warm.Declined
                            if (attempts[url] === attempt && !attempt.cancel.isCanceled) fallback()
                        }
                    })
                return
            }
            attempt.state = Warm.Unsupported
        } catch (_: RuntimeException) { attempt.state = Warm.Declined }
        fallback()
    }

    @Volatile private var canvasPage = false
    override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? {
        original.shouldInterceptRequest(view, request)?.let { return it }
        if (request.method != "GET" || request.url.scheme != "https") return null
        val host = request.url.host ?: return null
        val local = host == "experiencia21.tec.mx"
        if (!local && !host.endsWith(".instructure.com") && host != "du11hjcvx0uqb.cloudfront.net") return null
        if (!request.isForMainFrame && !canvasPage) return null
        return try {
            val url = request.url.toString()
            val cookie = if (local) CookieManager.getInstance().getCookie(url).orEmpty() else ""
            if (local && request.isForMainFrame && cookie.isNotEmpty() &&
                request.requestHeaders.keys.none { it.equals("Authorization", true) }) {
                courseHome.matchEntire(url)?.let {
                    val tabs = "https://experiencia21.tec.mx/api/v1/courses/${it.groupValues[1]}/tabs"
                    val jar = CookieManager.getInstance().getCookie(tabs)
                    if (!jar.isNullOrEmpty()) nativeWarmMenu(url, jar)
                }
            }
            val page = request.isForMainFrame && url in listOf("$origin/", "$origin/calendar", "$origin/calendar/")
            val state = if (page) attempts[url]?.status() ?: Warm.Cold else Warm.Cold
            val data = nativeIntercept(url, cookie, JSONObject(request.requestHeaders).toString(), request.isForMainFrame)
            if (page) nativePageDecision(url != "$origin/", data != null, state.code)
            // null hands the main document back to WebView, including its prefetch cache.
            if (data == null) return null
            val n = ByteBuffer.wrap(data).int
            require(n in 1..(data.size - 4))
            val json = JSONObject(String(data, 4, n, Charsets.UTF_8))
            val headers = json.keys().asSequence().associateWith { json.getString(it) }
            val type = headers.getValue("content-type")
            val mime = type.substringBefore(';').trim()
            val charset = if (mime.startsWith("text/") || mime.contains("json") || mime.contains("javascript"))
                type.substringAfter("charset=", "UTF-8").substringBefore(';').trim() else null
            WebResourceResponse(mime, charset, 200, "OK", headers,
                ByteArrayInputStream(data, 4 + n, data.size - 4 - n))
        } catch (_: Exception) { null }
    }

    override fun onPageStarted(view: WebView, url: String, favicon: Bitmap?) {
        canvasPage = url.startsWith("https://experiencia21.tec.mx/")
        navigation++
        if (!canvasPage || url.removePrefix(origin).substringBefore('?').split('/').any {
                it.lowercase() in setOf("logout", "login", "oauth", "saml", "session", "sessions")
            }) clearWarmPages(view)
        original.onPageStarted(view, url, favicon)
    }
    override fun shouldOverrideUrlLoading(v: WebView, r: WebResourceRequest) = original.shouldOverrideUrlLoading(v, r)
    override fun doUpdateVisitedHistory(v: WebView, url: String, reload: Boolean) = original.doUpdateVisitedHistory(v, url, reload)
    override fun onPageFinished(v: WebView, url: String) = original.onPageFinished(v, url)
    override fun onReceivedError(v: WebView, r: WebResourceRequest, e: WebResourceError) = original.onReceivedError(v, r, e)
    override fun onPageCommitVisible(v: WebView, url: String) {
        original.onPageCommitVisible(v, url)
        val page = url.substringBefore('#')
        if (page != "$origin/" && page != "$origin/calendar" && page != "$origin/calendar/" &&
            page != "$origin/courses" && !courseHome.matches(page)) return
        attempts.remove(page)?.cancel?.cancel()
        val epoch = navigation
        val agent = v.settings.userAgentString
        val language = v.resources.configuration.locales[0].toLanguageTag()
        // Never block the UI thread on cookie storage or the network.
        CompletableFuture.runAsync {
            val cookies = CookieManager.getInstance()
            for (target in listOf("/", "/calendar")) {
                if (page.trimEnd('/') == (origin + target).trimEnd('/')) continue
                val destination = origin + target
                if (!signedIn(cookies.getCookie(destination).orEmpty())) continue
                v.post {
                    if (epoch == navigation && v.isAttachedToWindow && v.url?.substringBefore('#') == page) {
                        prefetch(v, destination) {
                            CompletableFuture.runAsync {
                                val live = cookies.getCookie(destination).orEmpty()
                                if (epoch == navigation && signedIn(live))
                                    nativeWarmNavigation(page, target, live, agent, language)
                            }
                        }
                    }
                }
            }
        }
    }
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
