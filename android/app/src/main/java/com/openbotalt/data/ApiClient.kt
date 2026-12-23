package com.openbotalt.data

import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import java.util.concurrent.TimeUnit

/**
 * Daemon client for openbotd (:4319). Base URL comes from pairing:
 * Cloudflare `https://<user-id>.<domain>` (primary) or Tailscale
 * MagicDNS `http://<device>.<tailnet>.ts.net:4319` (secondary).
 */
class ApiClient(
    var baseUrl: String,
    var token: String,
) {
    val json = Json { ignoreUnknownKeys = true; encodeDefaults = true }
    val http: OkHttpClient = OkHttpClient.Builder()
        .connectTimeout(15, TimeUnit.SECONDS)
        .readTimeout(120, TimeUnit.SECONDS)
        .build()
    val jsonType = "application/json".toMediaType()

    suspend inline fun <reified T> get(path: String): Result<T> = io {
        val req = request(path).get().build()
        http.newCall(req).execute().use { resp ->
            val body = resp.body?.string().orEmpty()
            if (!resp.isSuccessful) error("HTTP ${resp.code}: $body")
            json.decodeFromString<T>(body)
        }
    }

    suspend inline fun <reified T> post(path: String, payload: Any?, crossinline encode: (Any?) -> String): Result<T> = io {
        @Suppress("UNCHECKED_CAST")
        val bodyStr = encode(payload)
        val req = request(path).post(bodyStr.toRequestBody(jsonType)).build()
        http.newCall(req).execute().use { resp ->
            val body = resp.body?.string().orEmpty()
            if (!resp.isSuccessful) error("HTTP ${resp.code}: $body")
            json.decodeFromString<T>(body)
        }
    }

    suspend inline fun <reified T> put(path: String, payload: Any?, crossinline encode: (Any?) -> String): Result<T> = io {
        val bodyStr = encode(payload)
        val req = request(path).put(bodyStr.toRequestBody(jsonType)).build()
        http.newCall(req).execute().use { resp ->
            val body = resp.body?.string().orEmpty()
            if (!resp.isSuccessful) error("HTTP ${resp.code}: $body")
            json.decodeFromString<T>(body)
        }
    }

    suspend fun health(): Boolean = io {
        val req = Request.Builder().url("${baseUrl.trimEnd('/')}/health").build()
        http.newCall(req).execute().use { it.isSuccessful }
    }.getOrDefault(false)

    suspend fun pair(code: String, deviceName: String = "android"): Result<PairResponse> = io {
        val payload = json.encodeToString(PairRequest.serializer(), PairRequest(code, deviceName))
        val req = Request.Builder().url("${baseUrl.trimEnd('/')}/api/pair")
            .post(payload.toRequestBody(jsonType)).build()
        http.newCall(req).execute().use { resp ->
            val body = resp.body?.string().orEmpty()
            if (!resp.isSuccessful) error("pairing failed HTTP ${resp.code}")
            val parsed = json.decodeFromString<PairResponse>(body)
            token = parsed.token
            parsed
        }
    }

    suspend fun agents(): Result<List<Agent>> = get("/api/agents")
    suspend fun createAgent(a: Agent): Result<Agent> =
        post("/api/agents", a) { json.encodeToString(Agent.serializer(), it as Agent) }

    suspend fun messages(agentId: String): Result<List<ChatMessage>> = get("/api/agents/$agentId/messages")

    suspend fun send(
        agentId: String,
        text: String,
        harness: String? = null,
        model: String? = null,
        reasoningEffort: String? = null,
    ): Result<ChatMessage> =
        post("/api/agents/$agentId/messages", SendMessageRequest(text = text, model = model, harness = harness, reasoningEffort = reasoningEffort)) {
            json.encodeToString(SendMessageRequest.serializer(), it as SendMessageRequest)
        }

    suspend fun updateAgent(agentId: String, patch: JsonObject): Result<Agent> =
        put("/api/agents/$agentId", patch) { it.toString() }

    suspend fun agentInstructionsFile(agentId: String): Result<InstructionsFile> =
        get("/api/agents/$agentId/instructions-file")

    suspend fun saveInstructionsFile(agentId: String, text: String, expected: String? = null): Result<JsonObject> {
        val payload = buildJsonObject {
            put("text", JsonPrimitive(text))
            if (expected != null) put("expected", JsonPrimitive(expected))
        }
        return put("/api/agents/$agentId/instructions-file", payload) { it.toString() }
    }

    suspend fun harnesses(): Result<List<HarnessInfo>> = get("/api/harnesses")
    suspend fun models(harnessId: String): Result<List<ModelInfo>> = get("/api/harnesses/$harnessId/models")
    suspend fun catalog(): Result<JsonObject> = get("/api/catalog")
    suspend fun harnessAuth(harnessId: String): Result<AuthDetail> = get("/api/harnesses/$harnessId/auth")
    suspend fun authFlows(): Result<List<AuthFlow>> = get("/api/auth/flows")

    suspend fun startAuth(harnessId: String, method: String, provider: String? = null, key: String? = null): Result<AuthActionResult> {
        val payload = buildJsonObject {
            put("method", JsonPrimitive(method))
            if (!provider.isNullOrBlank()) put("provider", JsonPrimitive(provider))
            if (!key.isNullOrBlank()) put("key", JsonPrimitive(key))
        }
        return post("/api/harnesses/$harnessId/auth/start", payload) { it.toString() }
    }

    suspend fun respondAuth(harnessId: String, flowId: String?, value: String): Result<AuthActionResult> {
        val payload = buildJsonObject {
            if (!flowId.isNullOrBlank()) put("flow_id", JsonPrimitive(flowId))
            put("value", JsonPrimitive(value))
        }
        return post("/api/harnesses/$harnessId/auth/respond", payload) { it.toString() }
    }

    suspend fun cancelAuth(harnessId: String, flowId: String? = null): Result<AuthActionResult> {
        val payload = buildJsonObject {
            if (!flowId.isNullOrBlank()) put("flow_id", JsonPrimitive(flowId))
        }
        return post("/api/harnesses/$harnessId/auth/cancel", payload) { it.toString() }
    }

    suspend fun logoutHarness(harnessId: String, provider: String? = null): Result<AuthActionResult> {
        val payload = buildJsonObject {
            if (!provider.isNullOrBlank()) put("provider", JsonPrimitive(provider))
        }
        return post("/api/harnesses/$harnessId/auth/logout", payload) { it.toString() }
    }
    suspend fun stats(agentId: String): Result<ResourceStats> = get("/api/stats?agent_id=$agentId")
    suspend fun tunnels(): Result<TunnelStatus> = get("/api/tunnels")
    suspend fun notch(): Result<NotchPresentation> = get("/api/notch")

    suspend fun sttStatus(): Result<kotlinx.serialization.json.JsonObject> = get("/api/stt/status")

    suspend fun pauseAgent(agentId: String, paused: Boolean): Result<kotlinx.serialization.json.JsonObject> =
        post("/api/agents/$agentId/pause", kotlinx.serialization.json.buildJsonObject {
            put("paused", kotlinx.serialization.json.JsonPrimitive(paused))
        }) { it.toString() }

    suspend fun stopAgent(agentId: String): Result<kotlinx.serialization.json.JsonObject> =
        post("/api/agents/$agentId/stop", kotlinx.serialization.json.buildJsonObject { }) { it.toString() }

    suspend fun deleteAgent(agentId: String): Result<Unit> = io {
        val req = request("/api/agents/$agentId").delete().build()
        http.newCall(req).execute().use { resp ->
            if (!resp.isSuccessful) error("HTTP ${resp.code}")
            Unit
        }
    }

    /** Speak [text] with the daemon's configured TTS engine/voice; returns WAV bytes. */
    suspend fun speak(text: String): Result<ByteArray> = io {
        val settings = get<kotlinx.serialization.json.JsonObject>("/api/settings").getOrThrow()
        val engine = settings["tts_engine"]?.toString()?.trim('"')?.ifEmpty { "kokoro" } ?: "kokoro"
        val voice = settings["tts_voice"]?.toString()?.trim('"') ?: ""
        val payload = kotlinx.serialization.json.buildJsonObject {
            put("engine", kotlinx.serialization.json.JsonPrimitive(engine))
            put("voice", kotlinx.serialization.json.JsonPrimitive(voice))
            put("speed", kotlinx.serialization.json.JsonPrimitive(1.0))
            put("text", kotlinx.serialization.json.JsonPrimitive(text))
        }
        val req = request("/api/tts/speak").post(payload.toString().toRequestBody(jsonType)).build()
        http.newCall(req).execute().use { resp ->
            if (!resp.isSuccessful) error("speak HTTP ${resp.code}")
            resp.body?.bytes() ?: error("empty speech response")
        }
    }

    fun request(path: String): Request.Builder {
        val b = Request.Builder().url("${baseUrl.trimEnd('/')}$path")
        if (token.isNotEmpty()) b.header("Authorization", "Bearer $token")
        return b
    }

    suspend fun <T> io(block: suspend () -> T): Result<T> = withContext(Dispatchers.IO) {
        try { Result.success(block()) } catch (t: Throwable) { Result.failure(t) }
    }
}
