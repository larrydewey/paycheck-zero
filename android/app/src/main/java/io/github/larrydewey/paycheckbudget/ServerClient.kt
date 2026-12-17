package io.github.larrydewey.paycheckbudget

import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.io.IOException
import java.net.URI
import java.util.concurrent.TimeUnit

/**
 * Talks to the person's PaycheckZero server: signs in with the REST API,
 * keeps the rotating refresh token, and makes authenticated calls to the
 * budget endpoints. Every call runs on one background thread (see
 * MainActivity), so token refreshes never race each other.
 */
class ServerClient(private val store: SecureStore) {
    class Reply(val status: Int, val body: String)
    class SignInError(message: String) : Exception(message)

    private val http = OkHttpClient.Builder()
        .connectTimeout(20, TimeUnit.SECONDS)
        // A first Plaid sync can bring in two years of transactions.
        .readTimeout(180, TimeUnit.SECONDS)
        .writeTimeout(60, TimeUnit.SECONDS)
        .build()
    private val json = "application/json; charset=utf-8".toMediaType()

    val signedIn: Boolean get() = store.server != null && store.refreshToken != null

    fun signIn(serverInput: String, email: String, password: String) {
        val server = normalize(serverInput)
        val body = JSONObject().put("email", email).put("password", password).toString()
        val r = try {
            send("POST", "$server/api/v1/auth/login", body, null)
        } catch (e: IOException) {
            throw SignInError("Couldn’t reach $server. Check the address, and that this phone can reach it (same Wi-Fi for a home server).")
        }
        when {
            r.status == 401 -> throw SignInError("That email and password didn’t work on this server.")
            r.status !in 200..299 -> throw SignInError("The server answered ${r.status}. Is this a PaycheckZero server?")
        }
        val tokens = try { JSONObject(r.body) } catch (e: Exception) { throw SignInError("That address doesn’t look like a PaycheckZero server.") }
        store.server = server
        store.email = email
        store.accessToken = tokens.getString("access_token")
        store.refreshToken = tokens.getString("refresh_token")
    }

    fun signOut() {
        val server = store.server
        val refresh = store.refreshToken
        if (server != null && refresh != null) {
            try {
                send("POST", "$server/api/v1/auth/logout", JSONObject().put("refresh_token", refresh).toString(), null)
            } catch (_: IOException) {
                // Signed out here regardless; the token expires on its own.
            }
        }
        store.clearTokens()
    }

    /** An authenticated call; only the budget API is reachable from the page. */
    fun call(method: String, path: String, body: String?): Reply {
        require(path.startsWith("/api/v1/budget/") && !path.contains("..")) { "path not allowed" }
        require(method in setOf("GET", "POST", "PUT", "DELETE")) { "method not allowed" }
        val server = store.server ?: return Reply(401, "")
        val access = store.accessToken
        if (access != null) {
            val r = send(method, server + path, body, access)
            if (r.status != 401) return r
        }
        if (!refresh(server)) return Reply(401, "")
        return send(method, server + path, body, store.accessToken)
    }

    private fun refresh(server: String): Boolean {
        val rt = store.refreshToken ?: return false
        val r = send("POST", "$server/api/v1/auth/refresh", JSONObject().put("refresh_token", rt).toString(), null)
        if (r.status !in 200..299) {
            if (r.status in 400..499) store.clearTokens()
            return false
        }
        val tokens = JSONObject(r.body)
        store.accessToken = tokens.getString("access_token")
        store.refreshToken = tokens.getString("refresh_token")
        return true
    }

    private fun send(method: String, url: String, body: String?, bearer: String?): Reply {
        val rb = Request.Builder().url(url)
        if (bearer != null) rb.header("Authorization", "Bearer $bearer")
        val payload = when {
            body != null -> body.toRequestBody(json)
            method == "POST" || method == "PUT" -> "{}".toRequestBody(json)
            else -> null
        }
        rb.method(method, payload)
        http.newCall(rb.build()).execute().use { resp ->
            return Reply(resp.code, resp.body?.string().orEmpty())
        }
    }

    companion object {
        /** "budget.example.com" → "https://budget.example.com"; no trailing slash or path. */
        fun normalize(input: String): String {
            var s = input.trim().trimEnd('/')
            if (!s.contains("://")) s = "https://$s"
            val u = try { URI(s) } catch (e: Exception) { throw SignInError("That server address doesn’t look right.") }
            if ((u.scheme != "https" && u.scheme != "http") || u.host.isNullOrEmpty()) throw SignInError("That server address doesn’t look right.")
            return "${u.scheme}://${u.host}${if (u.port > 0) ":${u.port}" else ""}"
        }
    }
}
