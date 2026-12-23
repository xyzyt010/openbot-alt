@file:OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)

package com.openbotalt.ui

import android.Manifest
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Edit
import androidx.compose.material.icons.filled.Send
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.Surface
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.buildJsonObject
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.common.InputImage
import com.openbotalt.data.Agent
import com.openbotalt.data.ApiClient
import com.openbotalt.data.AuthFlow
import com.openbotalt.data.ChatMessage
import com.openbotalt.data.HarnessAuthState
import com.openbotalt.data.HarnessInfo
import com.openbotalt.data.InstructionsFile
import com.openbotalt.data.ModelInfo
import com.openbotalt.data.ResourceStats
import com.openbotalt.stt.AlwaysOnSttService
import com.openbotalt.stt.ModelDownloadState
import com.openbotalt.stt.ModelDownloader
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import android.content.Context
import android.media.MediaPlayer
import java.io.File

/** Play WAV bytes (daemon TTS) via MediaPlayer; errors go to [onError]. */
private fun playWavBytes(ctx: Context, bytes: ByteArray, onError: (String) -> Unit) {
    try {
        val f = File(ctx.cacheDir, "openbot-speak.wav")
        f.writeBytes(bytes)
        val mp = MediaPlayer()
        mp.setDataSource(f.absolutePath)
        mp.prepare()
        mp.setOnCompletionListener { it.release() }
        mp.setOnErrorListener { p, _, _ -> runCatching { p.release() }; onError("audio playback failed"); true }
        mp.start()
    } catch (t: Throwable) {
        onError(t.message ?: "playback failed")
    }
}

@Composable
fun PairScreen(
    initialUrl: String,
    initialCode: String = "",
    onPaired: (token: String, url: String) -> Unit,
) {
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var url by remember { mutableStateOf(initialUrl) }
    var code by remember { mutableStateOf(initialCode) }
    var busy by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var scanning by remember { mutableStateOf(false) }
    val camPerm = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) scanning = true else error = "Camera permission denied"
    }
    val previewView = remember { PreviewView(ctx) }
    val barcodeScanner = remember { BarcodeScanning.getClient() }

    fun connect(u: String, c: String) {
        if (u.isBlank() || c.isBlank()) { error = "Enter server URL and pairing code (shown on desktop)"; return }
        busy = true; error = null
        scope.launch {
            val client = ApiClient(u.trimEnd('/'), "")
            val res = client.pair(c.trim())
            busy = false
            res.onSuccess { pr ->
                ModelDownloader.enqueueAutoDownload(ctx)
                onPaired(pr.token, u.trimEnd('/'))
            }.onFailure { error = it.message }
        }
    }

    Column(Modifier.fillMaxSize().padding(20.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        Spacer(Modifier.height(24.dp))
        BloubBot(Modifier.size(110.dp), shape = "cercle", expressionId = "attentif", colorHex = "#3b93f0", mood = BotMood.IDLE)
        Text("OpenBot Alt", style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold)
        Text(
            "Pair with your computer. Use the server URL from the desktop (OpenTunnel, Cloudflare or Tailscale) " +
                "and the 6-digit code, or scan the QR payload. OpenTunnel URLs are end-to-end encrypted to your computer.",
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        if (initialCode.isNotBlank()) {
            Text(
                "Opened from a desktop pairing link — check the server URL and code below, then tap Connect to pair this device.",
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary,
            )
        }
        OutlinedTextField(url, { url = it }, label = { Text("Server URL") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
        OutlinedTextField(code, { code = it }, label = { Text("Pairing code") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
        Button(onClick = { connect(url, code) }, enabled = !busy, modifier = Modifier.fillMaxWidth()) {
            if (busy) CircularProgressIndicator(Modifier.size(18.dp))
            Text(" Connect")
        }
        OutlinedButton(
            onClick = { camPerm.launch(Manifest.permission.CAMERA) },
            modifier = Modifier.fillMaxWidth(),
        ) { Text("Scan pairing QR") }
        if (scanning) {
            AndroidView(factory = { previewView }, modifier = Modifier.fillMaxWidth().height(280.dp))
            val lifecycleOwner = LocalLifecycleOwner.current
            androidx.compose.runtime.DisposableEffect(scanning) {
                val providerFuture = ProcessCameraProvider.getInstance(ctx)
                providerFuture.addListener({
                    runCatching {
                        val provider = providerFuture.get()
                        val preview = Preview.Builder().build().also { it.setSurfaceProvider(previewView.surfaceProvider) }
                        val analysis = ImageAnalysis.Builder()
                            .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
                            .build()
                        analysis.setAnalyzer(ContextCompat.getMainExecutor(ctx)) { proxy ->
                            val media = proxy.image
                            if (media != null) {
                                val img = InputImage.fromMediaImage(media, proxy.imageInfo.rotationDegrees)
                                barcodeScanner.process(img)
                                    .addOnSuccessListener { barcodes ->
                                        val raw = barcodes.firstOrNull()?.rawValue.orEmpty()
                                        if (raw.isNotEmpty()) {
                                            val parts = raw.substringAfter("?", "").split("&").associate {
                                                val kv = it.split("=", limit = 2)
                                                kv.getOrElse(0) { "" } to java.net.URLDecoder.decode(kv.getOrElse(1) { "" }, "UTF-8")
                                            }
                                            parts["url"]?.let { url = it }
                                            val c = parts["code"]
                                            scanning = false
                                            if (c != null) { code = c; connect(url, c) }
                                        }
                                    }
                                    .addOnCompleteListener { proxy.close() }
                            } else proxy.close()
                        }
                        provider.unbindAll()
                        provider.bindToLifecycle(lifecycleOwner, CameraSelector.DEFAULT_BACK_CAMERA, preview, analysis)
                    }
                }, ContextCompat.getMainExecutor(ctx))
                onDispose { runCatching { providerFuture.get().unbindAll() } }
            }
            OutlinedButton(onClick = { scanning = false }, modifier = Modifier.fillMaxWidth()) { Text("Cancel scan") }
        }
        error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
        val dl = ModelDownloadState.progress.collectAsState().value
        val dlDone = ModelDownloadState.done.collectAsState().value
        if (!dlDone && dl > 0f) {
            Text("STT model (Cohere Nano, local) downloading… ${(dl * 100).toInt()}%")
            LinearProgressIndicator(progress = { dl }, modifier = Modifier.fillMaxWidth())
        }
    }
}

@Composable
fun AgentsScreen(
    client: ApiClient,
    onOpenAgent: (Agent) -> Unit,
    onConfigureStt: () -> Unit,
    onDisconnect: () -> Unit = {},
) {
    val ctx = LocalContext.current
    var agents by remember { mutableStateOf<List<Agent>>(emptyList()) }
    var harnesses by remember { mutableStateOf<List<HarnessInfo>>(emptyList()) }
    var error by remember { mutableStateOf<String?>(null) }
    var showCreate by remember { mutableStateOf(false) }
    var showProviders by remember { mutableStateOf(false) }
    var newName by remember { mutableStateOf("") }
    var newModel by remember { mutableStateOf("") }
    var newHarness by remember { mutableStateOf("opencode") }
    val scope = rememberCoroutineScope()
    // Switch reflects the SERVICE's real state (was local remember state that
    // showed ON even when permission was denied / service never started).
    val serviceListening by AlwaysOnSttService.listening.collectAsState()
    val serviceError by AlwaysOnSttService.error.collectAsState()
    val notifPermLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { }
    val permLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) {
            AlwaysOnSttService.start(ctx)
            if (android.os.Build.VERSION.SDK_INT >= 33) {
                notifPermLauncher.launch(android.Manifest.permission.POST_NOTIFICATIONS)
            }
        }
    }

    LaunchedEffect(client) {
        while (true) {
            client.agents().onSuccess { agents = it }.onFailure { error = it.message }
            client.harnesses().onSuccess { harnesses = it }
            delay(3000)
        }
    }

    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("OpenBot Alt") },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.surface),
            )
        },
    ) { pad ->
        Column(Modifier.fillMaxSize().padding(pad).padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            error?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            OutlinedButton(onClick = { showProviders = true }, modifier = Modifier.fillMaxWidth()) {
                Text("Providers & sign-in  (${harnesses.count { it.auth.signedIn }} signed in / ${harnesses.count { it.installed }} installed)")
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Always-on local STT (clean mode)", Modifier.weight(1f))
                Switch(serviceListening, { v ->
                    if (v) {
                        permLauncher.launch(Manifest.permission.RECORD_AUDIO)
                        ModelDownloader.enqueueAutoDownload(ctx)
                    } else AlwaysOnSttService.stop(ctx)
                })
            }
            serviceError?.let {
                Text("Dictation service: $it", color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text("Connected to ${client.baseUrl}", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.weight(1f))
                TextButton(onClick = { AlwaysOnSttService.stop(ctx); onDisconnect() }) { Text("Unpair") }
            }
            val dlProgress = ModelDownloadState.progress.collectAsState().value
            val dlDone = ModelDownloadState.done.collectAsState().value
            if (!dlDone) {
                Text("Cohere Transcribe Nano model: ${if (dlProgress > 0) "${(dlProgress * 100).toInt()}%" else "queued"}", style = MaterialTheme.typography.bodySmall)
                LinearProgressIndicator(progress = { dlProgress.coerceAtLeast(0.02f) }, modifier = Modifier.fillMaxWidth())
            }
            Text("Agents", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold)
            LazyColumn(verticalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.weight(1f)) {
                items(agents, key = { it.id.ifEmpty { it.name } }) { a ->
                    val seeded = remember(a.avatarSeed, a.avatarColor, a.avatarHue, a.avatarShape, a.avatarExpression) {
                        seededProfile(a.avatarSeed.ifEmpty { a.id }, a.avatarHue, a.avatarColor)
                    }
                    Card(
                        modifier = Modifier.fillMaxWidth().clickable { onOpenAgent(a) },
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant),
                    ) {
                        Row(Modifier.padding(12.dp), verticalAlignment = Alignment.CenterVertically) {
                            BloubBot(
                                Modifier.size(52.dp),
                                shape = a.avatarShape.ifEmpty { seeded.shape },
                                expressionId = a.avatarExpression.ifEmpty { seeded.expression },
                                colorHex = a.avatarColor ?: seeded.colorHex,
                                mood = BotMood.IDLE,
                                cutoutColor = MaterialTheme.colorScheme.surfaceVariant,
                            )
                            Spacer(Modifier.width(10.dp))
                            Column {
                                Text(a.name, fontWeight = FontWeight.SemiBold)
                                Text("${a.harness} · ${a.model}", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            Spacer(Modifier.weight(1f))
                            var paused by remember(a.id) { mutableStateOf(false) }
                            TextButton(onClick = {
                                paused = !paused
                                scope.launch { client.pauseAgent(a.id, paused).onFailure { error = it.message } }
                            }) { Text(if (paused) "Resume" else "Pause", style = MaterialTheme.typography.labelMedium) }
                            TextButton(onClick = {
                                scope.launch { client.stopAgent(a.id).onFailure { error = it.message } }
                            }) { Text("Stop", style = MaterialTheme.typography.labelMedium) }
                        }
                    }
                }
            }
            if (showCreate) {
                OutlinedTextField(newName, { newName = it }, label = { Text("Agent name") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                OutlinedTextField(newModel, { newModel = it }, label = { Text("Model (blank = harness default)") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    harnesses.filter { it.installed }.forEach { h ->
                        if (h.id == newHarness) Button(onClick = { }) { Text(h.name) }
                        else OutlinedButton(onClick = { newHarness = h.id }) { Text(h.name + if (h.auth.signedIn) " ✓" else "") }
                    }
                    if (harnesses.none { it.installed }) Text("No installed harness yet — install on desktop first", style = MaterialTheme.typography.bodySmall)
                }
                Button(onClick = {
                    scope.launch {
                        val seeded = seededProfile("agent-${newName.hashCode()}")
                        val created = client.createAgent(
                            Agent(name = newName.ifBlank { "Buddy" }, harness = newHarness, model = newModel.trim(), avatarSeed = "agent-${newName.hashCode()}",
                                avatarColor = seeded.colorHex, avatarShape = seeded.shape, avatarExpression = seeded.expression)
                        )
                        created.onSuccess { showCreate = false; onOpenAgent(it) }.onFailure { error = it.message }
                    }
                }, modifier = Modifier.fillMaxWidth()) { Text("Create agent ($newHarness)") }
            }
            Button(onClick = { showCreate = !showCreate }, modifier = Modifier.fillMaxWidth()) {
                Icon(Icons.Filled.Add, contentDescription = null); Text(" New agent")
            }
            Text("Notch preview uses the same Bloub bot as desktop. Pairing token stays on this device.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
    }
    if (showProviders) {
        ProvidersScreen(client = client, onBack = { showProviders = false })
    }
}

@Composable
fun ChatScreen(
    client: ApiClient,
    agent: Agent,
    onBack: () -> Unit,
    onAgentUpdated: (Agent) -> Unit = {},
) {
    val ctx = LocalContext.current
    var showProfile by remember { mutableStateOf(false) }
    var messages by remember(agent.id) { mutableStateOf<List<ChatMessage>>(emptyList()) }
    var stats by remember(agent.id) { mutableStateOf<ResourceStats?>(null) }
    var draft by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var dictMode by remember { mutableStateOf(DictationMode.IDLE) }
    var heldText by remember { mutableStateOf("") }
    val scope = rememberCoroutineScope()
    val level by AlwaysOnSttService.level.collectAsState()
    val serviceError by AlwaysOnSttService.error.collectAsState()
    var pendingHold by remember { mutableStateOf(false) }
    val permLauncher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) {
            AlwaysOnSttService.start(ctx)
            if (pendingHold) { pendingHold = false; dictMode = DictationMode.HOLDING; heldText = "" }
        } else {
            pendingHold = false
            error = "Microphone permission denied — dictation unavailable"
        }
    }

    LaunchedEffect(agent.id) {
        while (true) {
            client.messages(agent.id).onSuccess { messages = it }.onFailure { error = it.message }
            client.stats(agent.id).onSuccess { stats = it }
            delay(1800)
        }
    }
    LaunchedEffect(Unit) {
        AlwaysOnSttService.transcripts.collect { text ->
            when (dictMode) {
                DictationMode.LOCKED -> draft = (draft + " " + text).trim()
                DictationMode.HOLDING -> heldText = (heldText + " " + text).trim() // invisible until release (spec)
                DictationMode.IDLE -> Unit
            }
        }
    }

    val seeded = remember(agent) { seededProfile(agent.avatarSeed.ifEmpty { agent.id }, agent.avatarHue, agent.avatarColor) }
    val mood = rememberBotMood(messages)
    val dark = true // app theme is dark v1

    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        BloubBot(
                            Modifier.size(40.dp),
                            shape = agent.avatarShape.ifEmpty { seeded.shape },
                            expressionId = agent.avatarExpression.ifEmpty { seeded.expression },
                            colorHex = agent.avatarColor ?: seeded.colorHex,
                            mood = if (dictMode != DictationMode.IDLE) BotMood.LISTENING else mood,
                            cutoutColor = MaterialTheme.colorScheme.surface,
                        )
                        Spacer(Modifier.width(8.dp))
                        Column {
                            Text(agent.name, fontWeight = FontWeight.Bold)
                            Text("${agent.harness} · ${agent.model.ifBlank { "default model" }} · ${agent.reasoningEffort}", style = MaterialTheme.typography.bodySmall)
                        }
                    }
                },
                navigationIcon = { IconButton(onClick = onBack) { Text("‹", style = MaterialTheme.typography.headlineSmall) } },
                actions = { IconButton(onClick = { showProfile = true }) { Icon(Icons.Filled.Edit, contentDescription = "Agent profile") } },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.surface),
            )
        },
    ) { pad ->
        Column(Modifier.fillMaxSize().padding(pad)) {
            error?.let { Text(it, color = MaterialTheme.colorScheme.error, modifier = Modifier.padding(12.dp)) }
            stats?.let { st ->
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text("CPU ${st.cpuUtilization?.let { "${it.toInt()}%" } ?: "—"}", style = MaterialTheme.typography.labelSmall)
                    Text("Mem ${fmtBytes(st.usedMemoryBytes)} / ${fmtBytes(st.totalMemoryBytes)}", style = MaterialTheme.typography.labelSmall)
                    Text("Disk ${fmtBytes(st.storageUsedBytes)} / ${fmtBytes(st.storageTotalBytes)}", style = MaterialTheme.typography.labelSmall)
                    val ctx = if (st.contextAvailable && st.contextUsedTokens != null) {
                        fmtTokens(st.contextUsedTokens) + (st.contextLimitTokens?.let { " / ${fmtTokens(it)}" } ?: "")
                    } else "—"
                    Text("Context $ctx", style = MaterialTheme.typography.labelSmall)
                }
            }
            LazyColumn(Modifier.weight(1f).padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                items(messages, key = { it.id }) { m ->
                    val isUser = m.role == "user"
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = if (isUser) Arrangement.End else Arrangement.Start) {
                        Card(
                            colors = CardDefaults.cardColors(
                                containerColor = if (isUser) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceVariant
                            ),
                            shape = RoundedCornerShape(16.dp),
                            modifier = Modifier.fillMaxWidth(0.85f),
                        ) {
                            Column(Modifier.padding(10.dp)) {
                                Text(
                                    m.role + when (m.status) { "pending" -> " · queued"; "running" -> " · running"; "failed" -> " · failed"; else -> "" },
                                    style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                )
                                Text(m.text)
                                if (m.role == "handoff") {
                                    Text("Context handoff", style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.primary)
                                }
                                m.usage?.let { u ->
                                    val window = u.maxTokens?.let { " / ${fmtTokens(it)}" } ?: ""
                                    Text(
                                        "${u.source} · ${fmtTokens(u.usedTokens)}$window context · ${fmtTokens(u.inputTokens)} in · ${fmtTokens(u.outputTokens)} out" +
                                            (u.costUsd?.takeIf { it > 0.0 }?.let { " · $${"%.4f".format(it)}" } ?: ""),
                                        style = MaterialTheme.typography.labelSmall,
                                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                if (!isUser) {
                                    TextButton(onClick = {
                                        scope.launch {
                                            client.speak(m.text)
                                                .onSuccess { bytes -> playWavBytes(ctx, bytes) { msg -> error = msg } }
                                                .onFailure { error = "TTS: ${it.message}" }
                                        }
                                    }) { Text("Listen", style = MaterialTheme.typography.labelMedium) }
                                }
                            }
                        }
                    }
                }
            }
            serviceError?.let {
                if (dictMode != DictationMode.IDLE) {
                    Text("Dictation service: $it", color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(horizontal = 12.dp))
                }
            }
            if (dictMode != DictationMode.IDLE) {
                DictationBar(
                    mode = dictMode, rawLevel = level, dark = dark,
                    onCancel = { dictMode = DictationMode.IDLE; heldText = ""; AlwaysOnSttService.stop(ctx) },
                    onStop = {
                        dictMode = DictationMode.IDLE
                        if (heldText.isNotBlank()) draft = (draft + " " + heldText).trim()
                        heldText = ""
                    },
                    onSend = {
                        val text = (draft + " " + heldText).trim()
                        dictMode = DictationMode.IDLE; heldText = ""
                        // Sending ends dictation: stop the service so the mic
                        // doesn't stay hot in IDLE dropping transcripts.
                        AlwaysOnSttService.stop(ctx)
                        if (text.isNotBlank()) scope.launch { client.send(agent.id, text, harness = agent.harness, model = agent.model.ifBlank { null }, reasoningEffort = agent.reasoningEffort).onFailure { error = it.message }; draft = "" }
                    },
                )
            }
            Row(Modifier.fillMaxWidth().padding(10.dp), verticalAlignment = Alignment.CenterVertically) {
                OutlinedTextField(
                    draft, { draft = it },
                    placeholder = { Text("Message ${agent.name}…") },
                    modifier = Modifier.weight(1f),
                )
                Spacer(Modifier.width(6.dp))
                MicHoldButton(
                    mode = dictMode, rawLevel = level,
                    onPressBegin = {
                        if (ContextCompat.checkSelfPermission(ctx, Manifest.permission.RECORD_AUDIO) == android.content.pm.PackageManager.PERMISSION_GRANTED) {
                            AlwaysOnSttService.start(ctx)
                            dictMode = DictationMode.HOLDING; heldText = ""
                        } else {
                            // Permission first: starting the mic FGS before the grant
                            // throws/starts dead on API 31+. The launcher callback
                            // begins the hold once granted.
                            pendingHold = true
                            permLauncher.launch(Manifest.permission.RECORD_AUDIO)
                        }
                    },
                    onPressEnd = { lock, cancel, tap ->
                        when {
                            cancel -> { dictMode = DictationMode.IDLE; heldText = ""; AlwaysOnSttService.stop(ctx) }
                            lock || tap -> dictMode = DictationMode.LOCKED // tap-to-lock: transcripts stream to draft
                            else -> {
                                // release: stop-and-send held text; service stops either way
                                val text = heldText.trim()
                                dictMode = DictationMode.IDLE; heldText = ""
                                AlwaysOnSttService.stop(ctx)
                                if (text.isNotBlank()) scope.launch { client.send(agent.id, text, harness = agent.harness, model = agent.model.ifBlank { null }, reasoningEffort = agent.reasoningEffort).onFailure { error = it.message } }
                            }
                        }
                    },
                )
                Spacer(Modifier.width(4.dp))
                IconButton(onClick = {
                    val text = draft.trim(); if (text.isEmpty()) return@IconButton
                    scope.launch { client.send(agent.id, text, harness = agent.harness, model = agent.model.ifBlank { null }, reasoningEffort = agent.reasoningEffort).onFailure { error = it.message }; draft = "" }
                }) { Icon(Icons.Filled.Send, contentDescription = "Send") }
            }
        }
    }
    if (showProfile) {
        AgentSettingsDialog(client = client, agent = agent, onDismiss = { showProfile = false }, onUpdated = onAgentUpdated)
    }
}


/** In-app harness sign-in/sign-out: T3-Code-style live auth flows + OpenCode/Pi multi-provider + API keys. */
@Composable
fun ProvidersScreen(client: ApiClient, onBack: () -> Unit) {
    val scope = rememberCoroutineScope()
    var harnesses by remember { mutableStateOf<List<HarnessInfo>>(emptyList()) }
    var error by remember { mutableStateOf<String?>(null) }
    var selected by remember { mutableStateOf<String?>(null) }
    var auth by remember { mutableStateOf<HarnessAuthState?>(null) }
    var flow by remember { mutableStateOf<AuthFlow?>(null) }
    var methodId by remember { mutableStateOf("") }
    var provider by remember { mutableStateOf("") }
    var key by remember { mutableStateOf("") }
    var input by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }

    fun applyAuth(d: com.openbotalt.data.AuthDetail) {
        auth = d.auth
        flow = d.flow
        if (d.auth.methods.none { it.id == methodId }) {
            val def = d.auth.methods.firstOrNull { it.kind != "api_key" && it.kind != "external" } ?: d.auth.methods.firstOrNull()
            methodId = def?.id ?: ""
            provider = def?.defaultTarget ?: ""
        }
    }

    LaunchedEffect(Unit) {
        while (true) {
            client.harnesses().onSuccess { harnesses = it }.onFailure { error = it.message }
            val id = selected
            if (id != null) {
                client.harnessAuth(id).onSuccess { applyAuth(it) }.onFailure { error = it.message }
            }
            delay(900)
        }
    }

    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
        Scaffold(
            topBar = {
                TopAppBar(
                    title = { Text("Providers & sign-in") },
                    navigationIcon = { IconButton(onClick = onBack) { Text("‹", style = MaterialTheme.typography.headlineSmall) } },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.surface),
                )
            },
        ) { pad ->
            LazyColumn(Modifier.fillMaxSize().padding(pad).padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                item {
                    Text(
                        "Sign in or out of each harness in place. Device codes, browser/paste flows and API-key saves use the same live flows as desktop; raw keys never come back from the daemon.",
                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                error?.let { msg -> item { Text(msg, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) } }
                items(harnesses, key = { it.id }) { h ->
                    val open = selected == h.id
                    val a = if (open) auth else null
                    val f = if (open) flow else null
                    Card(
                        modifier = Modifier.fillMaxWidth().clickable {
                            if (open) { selected = null; auth = null; flow = null }
                            else { selected = h.id; auth = null; flow = null; methodId = ""; provider = ""; key = ""; input = ""; error = null }
                        },
                        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceVariant),
                    ) {
                        Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Column(Modifier.weight(1f)) {
                                    Text(h.name, fontWeight = FontWeight.SemiBold)
                                    Text(
                                        "${if (h.installed) (h.version ?: h.source) else "not installed"} · ${if (h.auth.signedIn) "signed in" else "signed out"}",
                                        style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    )
                                }
                                Text(if (open) "▾" else "▸", color = MaterialTheme.colorScheme.onSurfaceVariant)
                            }
                            if (h.description.isNotBlank()) Text(h.description, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            if (open) {
                                if (a == null) {
                                    Text("Loading sign-in state…", style = MaterialTheme.typography.bodySmall)
                                } else {
                                    if (a.signedIn) {
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            Text(a.email ?: a.account ?: "Signed in", Modifier.weight(1f), style = MaterialTheme.typography.bodyMedium)
                                            TextButton(enabled = !busy, onClick = {
                                                busy = true
                                                scope.launch {
                                                    client.logoutHarness(h.id).onSuccess { key = ""; input = ""; error = null }.onFailure { error = it.message }
                                                    busy = false
                                                }
                                            }) { Text("Sign out") }
                                        }
                                        if (a.providers.isNotEmpty()) Text("Providers: " + a.providers.joinToString(", "), style = MaterialTheme.typography.bodySmall)
                                        a.apiKeyHint?.let { Text("Saved API key: $it", style = MaterialTheme.typography.bodySmall) }
                                    }
                                    val activeFlow = f?.takeIf { it.active || it.phase == "failed" }
                                    if (activeFlow != null) {
                                        Card(colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface)) {
                                            Column(Modifier.fillMaxWidth().padding(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                                Text("${activeFlow.phase} · ${activeFlow.method}", fontWeight = FontWeight.SemiBold)
                                                activeFlow.message?.let { Text(it) }
                                                activeFlow.instructions?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                                                activeFlow.userCode?.let { Text(it, style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.Bold) }
                                                (activeFlow.verificationUrlComplete?.takeIf { it.isNotBlank() } ?: activeFlow.verificationUrl)?.let {
                                                    Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary)
                                                }
                                                if (activeFlow.outputTail.isNotBlank()) Text(activeFlow.outputTail.take(400), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                                activeFlow.error?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
                                                if (activeFlow.active && (activeFlow.phase == "awaiting_input" || activeFlow.phase == "awaiting_key" || activeFlow.flow == "paste")) {
                                                    OutlinedTextField(input, { input = it }, label = { Text("Paste code or redirect URL") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                                                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                                        Button(enabled = input.isNotBlank() && !busy, onClick = {
                                                            busy = true
                                                            scope.launch {
                                                                client.respondAuth(h.id, activeFlow.id, input.trim()).onSuccess { input = ""; error = null }.onFailure { error = it.message }
                                                                busy = false
                                                            }
                                                        }) { Text("Submit") }
                                                        OutlinedButton(enabled = !busy, onClick = {
                                                            busy = true
                                                            scope.launch {
                                                                client.cancelAuth(h.id, activeFlow.id).onFailure { error = it.message }
                                                                busy = false
                                                            }
                                                        }) { Text("Cancel sign-in") }
                                                    }
                                                } else if (activeFlow.active) {
                                                    OutlinedButton(enabled = !busy, onClick = {
                                                        busy = true
                                                        scope.launch { client.cancelAuth(h.id, activeFlow.id).onFailure { error = it.message }; busy = false }
                                                    }) { Text("Cancel sign-in") }
                                                }
                                            }
                                        }
                                    }
                                    if (f == null || !f.active) {
                                        Text("Sign-in methods", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                        if (a.methods.isEmpty()) Text("This provider does not expose an in-app sign-in flow.", style = MaterialTheme.typography.bodySmall)
                                        a.methods.forEach { m ->
                                            val isSel = methodId == m.id
                                            Card(
                                                modifier = Modifier.fillMaxWidth().clickable { methodId = m.id; provider = m.defaultTarget ?: ""; key = "" },
                                                colors = CardDefaults.cardColors(containerColor = if (isSel) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surface),
                                            ) {
                                                Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                                    Text(m.label, fontWeight = FontWeight.SemiBold)
                                                    Text(m.description, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                                    if (isSel && m.kind != "external") {
                                                        if (m.targetRequired) {
                                                            OutlinedTextField(provider, { provider = it }, label = { Text("Provider / integration") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                                                            Text("Default: ${m.defaultTarget ?: ""}" + (m.keyEnv?.let { " · env $it" } ?: ""), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                                                        }
                                                        if (m.kind == "api_key" || m.requiresKey) {
                                                            OutlinedTextField(key, { key = it }, label = { Text("API key") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                                                        }
                                                        Button(enabled = h.installed && !busy, onClick = {
                                                            busy = true
                                                            scope.launch {
                                                                client.startAuth(h.id, m.id, provider.ifBlank { null }, key.ifBlank { null })
                                                                    .onSuccess { error = null; key = ""; input = "" }
                                                                    .onFailure { error = it.message }
                                                                busy = false
                                                            }
                                                        }) { Text(if (m.kind == "api_key" || m.requiresKey) "Save API key" else "Start sign-in") }
                                                    }
                                                    if (isSel && m.kind == "external") {
                                                        Text("This provider manages accounts in its own app (e.g. T3 Code). OpenBot uses the running server.", style = MaterialTheme.typography.bodySmall)
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/** OpenBot-style agent profile editor: name, description/instructions, harness+model+effort, workspace AGENTS.md. */
@Composable
fun AgentSettingsDialog(
    client: ApiClient,
    agent: Agent,
    onDismiss: () -> Unit,
    onUpdated: (Agent) -> Unit,
) {
    val scope = rememberCoroutineScope()
    var name by remember(agent.id) { mutableStateOf(agent.name) }
    var instructions by remember(agent.id) { mutableStateOf(agent.instructions) }
    var harness by remember(agent.id) { mutableStateOf(agent.harness) }
    var model by remember(agent.id) { mutableStateOf(agent.model) }
    var effort by remember(agent.id) { mutableStateOf(agent.reasoningEffort.ifBlank { "medium" }) }
    var harnesses by remember { mutableStateOf<List<HarnessInfo>>(emptyList()) }
    var models by remember { mutableStateOf<List<ModelInfo>>(emptyList()) }
    var query by remember { mutableStateOf("") }
    var file by remember { mutableStateOf<InstructionsFile?>(null) }
    var fileText by remember { mutableStateOf("") }
    var error by remember { mutableStateOf<String?>(null) }
    var status by remember { mutableStateOf<String?>(null) }
    var busy by remember { mutableStateOf(false) }
    val initialHarness = remember(agent.id) { agent.harness }
    val initialModel = remember(agent.id) { agent.model }

    LaunchedEffect(agent.id) {
        client.harnesses().onSuccess { list -> harnesses = list.filter { it.installed } }.onFailure { error = it.message }
        client.agentInstructionsFile(agent.id).onSuccess { file = it; fileText = it.text }.onFailure { error = it.message }
    }
    LaunchedEffect(harness) {
        client.models(harness).onSuccess { list ->
            models = list
            if (harness == initialHarness && model.isBlank()) model = initialModel
            if (model.isBlank()) {
                val def = list.firstOrNull { it.isDefault } ?: list.firstOrNull()
                model = def?.id ?: ""
                effort = def?.defaultReasoningEffort ?: effort
            }
        }.onFailure { error = "models: ${it.message}" }
    }
    val selectedModel = models.firstOrNull { it.id == model }
    val efforts = selectedModel?.reasoningEfforts?.takeIf { it.isNotEmpty() } ?: listOf("low", "medium", "high", "xhigh")

    Dialog(onDismissRequest = { if (!busy) onDismiss() }) {
        Surface(shape = RoundedCornerShape(18.dp), color = MaterialTheme.colorScheme.surface, modifier = Modifier.fillMaxWidth().heightIn(max = 640.dp)) {
            Column(Modifier.padding(16.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("Agent profile", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.Bold, modifier = Modifier.weight(1f))
                    TextButton(onClick = { if (!busy) onDismiss() }) { Text("Close") }
                }
                OutlinedTextField(name, { name = it }, label = { Text("Name") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                OutlinedTextField(instructions, { instructions = it }, label = { Text("Description / instructions") }, modifier = Modifier.fillMaxWidth().heightIn(min = 96.dp))
                Text("Harness", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    harnesses.forEach { h ->
                        if (h.id == harness) Button(onClick = { }) { Text(h.name) }
                        else OutlinedButton(onClick = { harness = h.id; model = ""; query = ""; effort = "medium" }) { Text(h.name) }
                    }
                }
                val hInfo = harnesses.firstOrNull { it.id == harness }
                if (hInfo != null && !hInfo.auth.signedIn) {
                    Text("Signed out — sign in from Providers & sign-in if this harness needs an account or key.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
                Text("Model & reasoning effort", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                Text("Current: ${model.ifBlank { "provider default" }}" + (selectedModel?.name?.takeIf { it.isNotBlank() && it != model }?.let { " ($it)" } ?: ""), style = MaterialTheme.typography.bodySmall)
                OutlinedTextField(query, { query = it }, label = { Text("Search models") }, modifier = Modifier.fillMaxWidth(), singleLine = true)
                val filtered = models.filter { query.isBlank() || it.id.contains(query, true) || it.name.contains(query, true) }.take(8)
                filtered.forEach { m ->
                    val sel = m.id == model
                    OutlinedButton(onClick = { model = m.id; if (m.reasoningEfforts.isNotEmpty()) effort = m.defaultReasoningEffort }, modifier = Modifier.fillMaxWidth()) {
                        Column(Modifier.fillMaxWidth()) {
                            Text((if (sel) "● " else "○ ") + (m.name.ifBlank { m.id }), fontWeight = if (sel) FontWeight.Bold else FontWeight.Normal, maxLines = 1)
                            val meta = listOfNotNull(
                                m.provider, m.contextWindow?.let { "${it / 1000}K ctx" },
                                if (m.vision) "vision" else null, if (m.isFree) "free" else null,
                            ).joinToString(" · ")
                            if (meta.isNotBlank()) Text(meta, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
                Row(Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    efforts.forEach { e ->
                        if (e == effort) Button(onClick = { }) { Text(e) }
                        else OutlinedButton(onClick = { effort = e }) { Text(e) }
                    }
                }
                Box(Modifier.fillMaxWidth().height(1.dp).background(MaterialTheme.colorScheme.surfaceVariant))
                Text("Workspace instructions · ${file?.fileName ?: "AGENTS.md"}", style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                OutlinedTextField(fileText, { fileText = it }, label = { Text("AGENTS.md") }, modifier = Modifier.fillMaxWidth().heightIn(min = 100.dp))
                error?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
                status?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary) }
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Button(enabled = !busy, onClick = {
                        busy = true; error = null; status = null
                        scope.launch {
                            val patch = buildJsonObject {
                                put("name", JsonPrimitive(name))
                                put("instructions", JsonPrimitive(instructions))
                                put("harness", JsonPrimitive(harness))
                                put("model", JsonPrimitive(model))
                                put("reasoning_effort", JsonPrimitive(effort))
                            }
                            client.updateAgent(agent.id, patch)
                                .onSuccess { onUpdated(it); status = "Profile saved" }
                                .onFailure { error = it.message }
                            busy = false
                        }
                    }) { Text("Save profile") }
                    OutlinedButton(enabled = !busy, onClick = {
                        busy = true; error = null; status = null
                        scope.launch {
                            client.saveInstructionsFile(agent.id, fileText, file?.text)
                                .onSuccess { file = (file ?: InstructionsFile()).copy(text = fileText, exists = true); status = "AGENTS.md saved" }
                                .onFailure { error = it.message }
                            busy = false
                        }
                    }) { Text("Save file") }
                    TextButton(enabled = !busy, onClick = {
                        busy = true; error = null; status = null
                        scope.launch {
                            client.agentInstructionsFile(agent.id)
                                .onSuccess { file = it; fileText = it.text }
                                .onFailure { error = it.message }
                            busy = false
                        }
                    }) { Text("Reload") }
                }
            }
        }
    }
}


private fun fmtBytes(n: Long): String {
    if (n < 1024) return "$n B"
    val units = listOf("KB", "MB", "GB", "TB")
    var v = n.toDouble() / 1024.0
    var i = 0
    while (v >= 1024.0 && i < units.lastIndex) { v /= 1024.0; i++ }
    return if (v >= 100) "%.0f %s".format(v, units[i]) else if (v >= 10) "%.1f %s".format(v, units[i]) else "%.2f %s".format(v, units[i])
}

private fun fmtTokens(n: Long): String {
    if (n < 1000) return n.toString()
    if (n < 10_000) return "%.1fk".format(n / 1000.0).replace(".0k", "k")
    if (n < 999_500) return "${(n + 500) / 1000}k"
    return "%.1fM".format(n / 1_000_000.0).replace(".0M", "M")
}
