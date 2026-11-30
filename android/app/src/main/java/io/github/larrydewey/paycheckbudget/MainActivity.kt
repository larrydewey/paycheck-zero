package io.github.larrydewey.paycheckbudget

import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.View
import android.view.ViewGroup
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.LinearLayout
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.JavaScriptReplyProxy
import androidx.webkit.WebViewAssetLoader
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import com.plaid.link.OpenPlaidLink
import com.plaid.link.Plaid
import com.plaid.link.configuration.LinkTokenConfiguration
import com.plaid.link.result.LinkExit
import com.plaid.link.result.LinkSuccess
import org.json.JSONObject
import java.util.concurrent.Executors

/**
 * Paycheck Budget for Android.
 *
 * The screens are the app's own page (`budget-app/index.html`, bundled as an
 * asset), so wording and behaviour match the web version exactly. Around it
 * this activity adds what a page can't do by itself:
 *
 * - a sign-in to the person's PaycheckZero server, with tokens kept in the
 *   Android Keystore, for syncing the budget between devices;
 * - Plaid's native Link SDK, for connecting banks (the server holds the
 *   Plaid secret and the bank access tokens; the phone only ever sees a
 *   short-lived link token and the one-time public token);
 * - the file picker for CSV imports, and opening bank websites in the browser.
 *
 * The page reaches this code through `PBNative`, a WebMessageListener that
 * WebView only exposes to pages from the app's own asset origin.
 */
class MainActivity : ComponentActivity() {
    private lateinit var web: WebView
    private lateinit var store: SecureStore
    private lateinit var server: ServerClient
    private val main = Handler(Looper.getMainLooper())
    /** One thread: calls stay in order and token refreshes never overlap. */
    private val net = Executors.newSingleThreadExecutor()

    private val assets by lazy {
        WebViewAssetLoader.Builder()
            .setDomain(HOST)
            .addPathHandler("/assets/", WebViewAssetLoader.AssetsPathHandler(this))
            .build()
    }

    private var fileCallback: ValueCallback<Array<Uri>>? = null
    private val pickFile = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        fileCallback?.onReceiveValue(if (uri != null) arrayOf(uri) else null)
        fileCallback = null
    }

    private var plaidReply: Pair<JavaScriptReplyProxy, Int>? = null
    private val plaidLink = registerForActivityResult(OpenPlaidLink()) { result ->
        val (proxy, id) = plaidReply ?: return@registerForActivityResult
        plaidReply = null
        when (result) {
            is LinkSuccess -> {
                val inst = result.metadata.institution
                ok(proxy, id, JSONObject()
                    .put("public_token", result.publicToken)
                    .put("institution", if (inst == null) JSONObject.NULL else JSONObject().put("id", inst.id).put("name", inst.name)))
            }
            is LinkExit -> fail(proxy, id, result.error?.displayMessage ?: result.error?.errorMessage ?: "", exit = true)
            else -> fail(proxy, id, "", exit = true)
        }
    }

    @SuppressLint("SetJavaScriptEnabled")
    override fun onCreate(savedInstanceState: Bundle?) {
        enableEdgeToEdge()
        super.onCreate(savedInstanceState)
        store = SecureStore(this)
        server = ServerClient(store)

        // The page's sky header runs up under the status bar; the bottom tab
        // bar sits above the gesture area.
        val top = View(this).apply { setBackgroundColor(getColor(R.color.sky)) }
        web = WebView(this)
        val bottom = View(this).apply { setBackgroundColor(getColor(R.color.page)) }
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(getColor(R.color.page))
            addView(top, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0))
            addView(web, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
            addView(bottom, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0))
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { v, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            top.layoutParams = top.layoutParams.apply { height = bars.top }
            bottom.layoutParams = bottom.layoutParams.apply { height = maxOf(bars.bottom, ime.bottom) }
            v.setPadding(bars.left, 0, bars.right, 0)
            WindowInsetsCompat.CONSUMED
        }
        setContentView(root)

        web.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = true // the budget lives in localStorage on the phone
            allowFileAccess = false
            allowContentAccess = false
            setSupportMultipleWindows(false)
            mediaPlaybackRequiresUserGesture = true
        }
        web.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? =
                assets.shouldInterceptRequest(request.url)

            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                if (request.url.host == HOST) return false
                // Bank websites and anything else open in the browser.
                try {
                    startActivity(Intent(Intent.ACTION_VIEW, request.url).addCategory(Intent.CATEGORY_BROWSABLE))
                } catch (_: ActivityNotFoundException) {
                }
                return true
            }
        }
        web.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(view: WebView, callback: ValueCallback<Array<Uri>>, params: FileChooserParams): Boolean {
                fileCallback?.onReceiveValue(null)
                fileCallback = callback
                return try {
                    pickFile.launch(arrayOf("text/csv", "text/comma-separated-values", "text/plain", "application/csv", "application/vnd.ms-excel", "application/octet-stream"))
                    true
                } catch (_: ActivityNotFoundException) {
                    fileCallback = null
                    false
                }
            }
        }

        if (WebViewFeature.isFeatureSupported(WebViewFeature.WEB_MESSAGE_LISTENER)) {
            WebViewCompat.addWebMessageListener(web, "PBNative", setOf("https://$HOST")) { _, message, origin, isMainFrame, proxy ->
                if (isMainFrame && origin.host == HOST) onMessage(message.data ?: return@addWebMessageListener, proxy)
            }
        } else {
            Toast.makeText(this, R.string.old_webview, Toast.LENGTH_LONG).show()
        }

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                // Close an open dialog first, then go back through tabs.
                web.evaluateJavascript("(()=>{const d=document.getElementById('dlg');if(d&&d.open){d.close();return 1}return 0})()") { closed ->
                    when {
                        closed == "1" -> {}
                        web.canGoBack() -> web.goBack()
                        else -> finish()
                    }
                }
            }
        })

        if (savedInstanceState != null) web.restoreState(savedInstanceState)
        // After an update, drop anything the WebView cached from the old version.
        val prefs = getSharedPreferences("app", MODE_PRIVATE)
        if (prefs.getInt("version", -1) != BuildConfig.VERSION_CODE) {
            web.clearCache(true)
            prefs.edit().putInt("version", BuildConfig.VERSION_CODE).apply()
        }
        if (web.url == null) web.loadUrl("$START?v=${BuildConfig.VERSION_CODE}")
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        web.saveState(outState)
    }

    override fun onDestroy() {
        net.shutdownNow()
        web.destroy()
        super.onDestroy()
    }

    // ------------------------------------------------------------------
    // Messages from the page: {id, op, ...}; answered with {id, ok, data|error}
    // ------------------------------------------------------------------

    private fun onMessage(raw: String, proxy: JavaScriptReplyProxy) {
        val m = try { JSONObject(raw) } catch (_: Exception) { return }
        val id = m.optInt("id")
        when (m.optString("op")) {
            "info" -> ok(proxy, id, info())
            "signIn" -> background(proxy, id) {
                server.signIn(m.optString("server"), m.optString("email").trim(), m.optString("password"))
                info()
            }
            "signOut" -> background(proxy, id) {
                server.signOut()
                info()
            }
            "api" -> background(proxy, id) {
                val body = if (m.isNull("body")) null else m.optString("body")
                val r = server.call(m.optString("method", "GET"), m.optString("path"), body)
                JSONObject().put("status", r.status).put("body", r.body)
            }
            "plaidLink" -> openPlaid(m.optString("token"), proxy, id)
            else -> fail(proxy, id, "Unknown request")
        }
    }

    private fun info() = JSONObject()
        .put("platform", "android")
        .put("version", BuildConfig.VERSION_NAME)
        .put("packageName", packageName)
        .put("signedIn", server.signedIn)
        .put("server", store.server ?: "")
        .put("email", store.email ?: "")

    private fun openPlaid(token: String, proxy: JavaScriptReplyProxy, id: Int) {
        if (!token.startsWith("link-")) return fail(proxy, id, "The server didn’t send a Plaid link token.")
        plaidReply?.let { (p, i) -> fail(p, i, "", exit = true) }
        plaidReply = proxy to id
        try {
            val session = Plaid.createPlaidLinkSession(application, LinkTokenConfiguration.Builder().token(token).build())
            plaidLink.launch(session)
        } catch (e: Exception) {
            plaidReply = null
            fail(proxy, id, "Plaid couldn’t start: ${e.message ?: e.javaClass.simpleName}")
        }
    }

    private fun background(proxy: JavaScriptReplyProxy, id: Int, work: () -> JSONObject) {
        net.execute {
            try {
                val data = work()
                main.post { ok(proxy, id, data) }
            } catch (e: ServerClient.SignInError) {
                main.post { fail(proxy, id, e.message ?: "Couldn’t sign in.") }
            } catch (e: Exception) {
                main.post { fail(proxy, id, "Couldn’t reach your server. ${e.message ?: ""}".trim()) }
            }
        }
    }

    // Only reached from a listener, which exists only when WEB_MESSAGE_LISTENER is supported.
    @SuppressLint("RequiresFeature")
    private fun ok(proxy: JavaScriptReplyProxy, id: Int, data: JSONObject) {
        proxy.postMessage(JSONObject().put("id", id).put("ok", true).put("data", data).toString())
    }

    @SuppressLint("RequiresFeature")
    private fun fail(proxy: JavaScriptReplyProxy, id: Int, error: String, exit: Boolean = false) {
        proxy.postMessage(JSONObject().put("id", id).put("ok", false).put("error", error).put("exit", exit).toString())
    }

    private companion object {
        const val HOST = WebViewAssetLoader.DEFAULT_DOMAIN // appassets.androidplatform.net
        const val START = "https://$HOST/assets/www/index.html"
    }
}
