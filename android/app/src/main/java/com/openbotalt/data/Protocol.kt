package com.openbotalt.data

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

/** Wire protocol — must match crates/ob-core/src/protocol.rs field-for-field. */

@Serializable
data class Agent(
    val id: String = "",
    val name: String = "",
    val instructions: String = "",
    val harness: String = "opencode",
    val model: String = "",
    @SerialName("reasoning_effort") val reasoningEffort: String = "medium",
    val workspace: String = "",
    @SerialName("avatar_seed") val avatarSeed: String = "",
    @SerialName("avatar_hue") val avatarHue: Int? = null,
    @SerialName("avatar_color") val avatarColor: String? = null,
    @SerialName("avatar_shape") val avatarShape: String = "cercle",
    @SerialName("avatar_expression") val avatarExpression: String = "neutre",
    @SerialName("created_at") val createdAt: Long = 0,
    val archived: Boolean = false,
)

@Serializable
data class TokenUsage(
    @SerialName("used_tokens") val usedTokens: Long = 0,
    @SerialName("max_tokens") val maxTokens: Long? = null,
    @SerialName("input_tokens") val inputTokens: Long = 0,
    @SerialName("cached_input_tokens") val cachedInputTokens: Long = 0,
    @SerialName("cache_creation_tokens") val cacheCreationTokens: Long = 0,
    @SerialName("output_tokens") val outputTokens: Long = 0,
    @SerialName("reasoning_output_tokens") val reasoningOutputTokens: Long = 0,
    @SerialName("total_tokens") val totalTokens: Long = 0,
    @SerialName("cost_usd") val costUsd: Double? = null,
    @SerialName("auto_compact_threshold") val autoCompactThreshold: Long? = null,
    val source: String = "",
    val provider: String = "",
    val model: String = "",
    @SerialName("session_id") val sessionId: String? = null,
    @SerialName("updated_at") val updatedAt: Long = 0,
    val available: Boolean = false,
    @SerialName("report_status") val reportStatus: String = "",
    val compactions: Int = 0,
)

@Serializable
data class ChatMessage(
    val id: String = "",
    @SerialName("agent_id") val agentId: String = "",
    val role: String = "",
    val text: String = "",
    val ts: Long = 0,
    val status: String = "",
    val usage: TokenUsage? = null,
)

@Serializable
data class AuthMethod(
    val id: String = "",
    val label: String = "",
    val description: String = "",
    val kind: String = "",
    val interactive: Boolean = false,
    @SerialName("requires_key") val requiresKey: Boolean = false,
    @SerialName("key_env") val keyEnv: String? = null,
    val url: String? = null,
    @SerialName("target_required") val targetRequired: Boolean = false,
    @SerialName("default_target") val defaultTarget: String? = null,
)

@Serializable
data class HarnessAuthState(
    val status: String = "unknown",
    val kind: String = "",
    val account: String? = null,
    val email: String? = null,
    @SerialName("signed_in") val signedIn: Boolean = false,
    @SerialName("api_key_saved") val apiKeySaved: Boolean = false,
    @SerialName("api_key_in_use") val apiKeyInUse: Boolean = false,
    @SerialName("api_key_hint") val apiKeyHint: String? = null,
    val methods: List<AuthMethod> = emptyList(),
    @SerialName("sign_in_hint") val signInHint: String = "",
    val message: String? = null,
    @SerialName("checked_at") val checkedAt: Long = 0,
    val providers: List<String> = emptyList(),
)

@Serializable
data class AuthFlow(
    val id: String = "",
    @SerialName("harness_id") val harnessId: String = "",
    val method: String = "",
    val phase: String = "",
    val flow: String = "",
    @SerialName("verification_url") val verificationUrl: String? = null,
    @SerialName("verification_url_complete") val verificationUrlComplete: String? = null,
    @SerialName("user_code") val userCode: String? = null,
    val instructions: String? = null,
    val provider: String? = null,
    val account: String? = null,
    val error: String? = null,
    val message: String? = null,
    @SerialName("output_tail") val outputTail: String = "",
    @SerialName("created_at") val createdAt: Long = 0,
    @SerialName("updated_at") val updatedAt: Long = 0,
    @SerialName("expires_at") val expiresAt: Long? = null,
    val active: Boolean = false,
)

@Serializable
data class AuthDetail(
    @SerialName("harness_id") val harnessId: String = "",
    val auth: HarnessAuthState = HarnessAuthState(),
    val flow: AuthFlow? = null,
)

@Serializable
data class AuthActionResult(
    val ok: Boolean = false,
    val flow: AuthFlow? = null,
    val auth: HarnessAuthState? = null,
    val error: String? = null,
)

@Serializable
data class InstructionsFile(
    @SerialName("file_name") val fileName: String = "AGENTS.md",
    val exists: Boolean = false,
    val text: String = "",
    val limit: Int = 32000,
    val path: String? = null,
)

@Serializable
data class HarnessInfo(
    val id: String = "",
    val name: String = "",
    val kind: String = "",
    val installed: Boolean = false,
    val source: String = "",
    @SerialName("binary_path") val binaryPath: String? = null,
    val version: String? = null,
    @SerialName("managed_version") val managedVersion: String? = null,
    @SerialName("latest_version") val latestVersion: String? = null,
    @SerialName("update_available") val updateAvailable: Boolean = false,
    val installable: Boolean = false,
    @SerialName("sign_in_hint") val signInHint: String = "",
    val description: String = "",
    @SerialName("default_model") val defaultModel: String = "",
    @SerialName("instruction_files") val instructionFiles: List<String> = emptyList(),
    val auth: HarnessAuthState = HarnessAuthState(),
)

@Serializable
data class ModelInfo(
    @SerialName("harness_id") val harnessId: String = "",
    val id: String = "",
    val name: String = "",
    val provider: String? = null,
    @SerialName("is_free") val isFree: Boolean = false,
    val source: String = "",
    @SerialName("fetched_at") val fetchedAt: Long = 0,
    val description: String = "",
    @SerialName("context_window") val contextWindow: Long? = null,
    @SerialName("max_output") val maxOutput: Long? = null,
    @SerialName("reasoning_efforts") val reasoningEfforts: List<String> = emptyList(),
    @SerialName("default_reasoning_effort") val defaultReasoningEffort: String = "medium",
    @SerialName("reasoning_effort_configurable") val reasoningEffortConfigurable: Boolean = true,
    val vision: Boolean = false,
    @SerialName("is_default") val isDefault: Boolean = false,
)

@Serializable
data class PairStartResponse(
    val code: String = "",
    @SerialName("server_url") val serverUrl: String = "",
    @SerialName("expires_at") val expiresAt: Long = 0,
    @SerialName("qr_payload") val qrPayload: String = "",
    val via: String = "",
)

@Serializable
data class PairRequest(val code: String = "", @SerialName("device_name") val deviceName: String? = null)

@Serializable
data class PairResponse(
    val token: String = "",
    @SerialName("server_url") val serverUrl: String = "",
    @SerialName("protocol_version") val protocolVersion: Int = 1,
)

@Serializable
data class SendMessageRequest(
    val text: String = "",
    @SerialName("agent_id") val agentId: String? = null,
    val model: String? = null,
    val harness: String? = null,
    @SerialName("reasoning_effort") val reasoningEffort: String? = null,
)

@Serializable
data class TunnelStatus(
    @SerialName("cloudflare_installed") val cloudflareInstalled: Boolean = false,
    @SerialName("cloudflare_public_url") val cloudflarePublicUrl: String? = null,
    @SerialName("cloudflare_running") val cloudflareRunning: Boolean = false,
    @SerialName("tailscale_installed") val tailscaleInstalled: Boolean = false,
    @SerialName("tailscale_magicdns") val tailscaleMagicdns: String? = null,
    @SerialName("tailscale_ip") val tailscaleIp: String? = null,
    @SerialName("tailscale_url") val tailscaleUrl: String? = null,
    @SerialName("opentunnel_installed") val opentunnelInstalled: Boolean = false,
    @SerialName("opentunnel_running") val opentunnelRunning: Boolean = false,
    @SerialName("opentunnel_service") val opentunnelService: String? = null,
    @SerialName("opentunnel_url") val opentunnelUrl: String? = null,
    @SerialName("opentunnel_hostname") val opentunnelHostname: String? = null,
    @SerialName("opentunnel_route") val opentunnelRoute: String? = null,
    @SerialName("opentunnel_profile") val opentunnelProfile: String? = null,
    @SerialName("opentunnel_error") val opentunnelError: String? = null,
    @SerialName("prefer_opentunnel") val preferOpentunnel: Boolean = true,
)

@Serializable
data class NotchPresentation(
    val mode: String = "idle",
    @SerialName("agent_id") val agentId: String? = null,
    val title: String = "",
    val subtitle: String = "",
    val priority: Int = 0,
)

@Serializable
data class ResourceStats(
    @SerialName("sampled_at") val sampledAt: Long = 0,
    @SerialName("cpu_utilization") val cpuUtilization: Double? = null,
    @SerialName("cpu_count") val cpuCount: Int = 0,
    @SerialName("total_memory_bytes") val totalMemoryBytes: Long = 0,
    @SerialName("available_memory_bytes") val availableMemoryBytes: Long = 0,
    @SerialName("used_memory_bytes") val usedMemoryBytes: Long = 0,
    @SerialName("pss_bytes") val pssBytes: Long = 0,
    @SerialName("rss_bytes") val rssBytes: Long = 0,
    @SerialName("process_count") val processCount: Int = 0,
    @SerialName("memory_limit_bytes") val memoryLimitBytes: Long = 0,
    @SerialName("memory_limit_source") val memoryLimitSource: String = "host",
    @SerialName("memory_total_bytes") val memoryTotalBytes: Long = 0,
    @SerialName("memory_available_bytes") val memoryAvailableBytes: Long = 0,
    @SerialName("memory_used_bytes") val memoryUsedBytes: Long = 0,
    @SerialName("storage_used_bytes") val storageUsedBytes: Long = 0,
    @SerialName("storage_total_bytes") val storageTotalBytes: Long = 0,
    @SerialName("storage_available_bytes") val storageAvailableBytes: Long = 0,
    @SerialName("cpu_used_cores") val cpuUsedCores: Double = 0.0,
    @SerialName("cpu_limit_cores") val cpuLimitCores: Double = 0.0,
    @SerialName("cpu_host_percent") val cpuHostPercent: Double = 0.0,
    @SerialName("process_cpu_percent") val processCpuPercent: Double = 0.0,
    @SerialName("cpu_pressure") val cpuPressure: String = "none",
    @SerialName("memory_pressure") val memoryPressure: String = "none",
    @SerialName("io_pressure") val ioPressure: String = "none",
    @SerialName("disk_pressure") val diskPressure: String = "none",
    @SerialName("context_available") val contextAvailable: Boolean = false,
    @SerialName("context_used_tokens") val contextUsedTokens: Long? = null,
    @SerialName("context_limit_tokens") val contextLimitTokens: Long? = null,
    @SerialName("context_remaining_tokens") val contextRemainingTokens: Long? = null,
    @SerialName("context_used_pct") val contextUsedPct: Double? = null,
    @SerialName("context_input_tokens") val contextInputTokens: Long? = null,
    @SerialName("context_cached_input_tokens") val contextCachedInputTokens: Long? = null,
    @SerialName("context_output_tokens") val contextOutputTokens: Long? = null,
    @SerialName("context_reasoning_tokens") val contextReasoningTokens: Long? = null,
    @SerialName("context_auto_compact_threshold") val contextAutoCompactThreshold: Long? = null,
    @SerialName("context_cost_usd") val contextCostUsd: Double? = null,
    @SerialName("context_source") val contextSource: String = "",
    @SerialName("context_model") val contextModel: String = "",
)
