package com.openbotalt

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.openbotalt.data.Agent
import com.openbotalt.data.ApiClient
import com.openbotalt.data.TokenStore
import kotlinx.coroutines.launch
import com.openbotalt.stt.ModelDownloader
import com.openbotalt.ui.AgentsScreen
import com.openbotalt.ui.BloubBot
import com.openbotalt.ui.BotMood
import com.openbotalt.ui.ChatScreen
import com.openbotalt.ui.PairScreen
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Alignment
import androidx.compose.ui.unit.dp

private val DarkScheme = darkColorScheme(
    primary = androidx.compose.ui.graphics.Color(0xFF7DD3FC),
    background = androidx.compose.ui.graphics.Color(0xFF101014),
    surface = androidx.compose.ui.graphics.Color(0xFF17171C),
    surfaceVariant = androidx.compose.ui.graphics.Color(0xFF1F1F26),
    onSurface = androidx.compose.ui.graphics.Color(0xFFEEEEF2),
)

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        val store = TokenStore(applicationContext)
        // deep link: openbot-alt://pair?url=..&code=..
        val deepUrl = intent?.data?.getQueryParameter("url")
        val deepCode = intent?.data?.getQueryParameter("code")

        setContent {
            MaterialTheme(colorScheme = DarkScheme) {
                Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.background) {
                    var token by remember { mutableStateOf<String?>(null) }
                    var url by remember { mutableStateOf("") }
                    var loaded by remember { mutableStateOf(false) }
                    var selected by remember { mutableStateOf<Agent?>(null) }

                    LaunchedEffect(Unit) {
                        token = store.token().ifEmpty { null }
                        url = store.url().ifEmpty { deepUrl.orEmpty() }
                        loaded = true
                        // STT model auto-downloads after installation/first run (lowest usable quant, CPU).
                        ModelDownloader.enqueueAutoDownload(applicationContext)
                        // Deep links NO LONGER auto-pair (any app/site could fire
                        // openbot-alt://pair?url=<attacker>&code=<x> and silently
                        // pair this device to an attacker server). The link now
                        // prefills the Pair screen (url + code) and the USER taps
                        // Connect to confirm.
                    }

                    if (!loaded) {
                        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                            BloubBot(Modifier.size(120.dp), shape = "cercle", expressionId = "attentif", colorHex = "#3b93f0", mood = BotMood.CONNECTING)
                        }
                    } else if (token.isNullOrEmpty()) {
                        PairScreen(initialUrl = url, initialCode = deepCode.orEmpty()) { tok, u ->
                            token = tok; url = u
                            scopeLaunch { store.save(tok, u) }
                        }
                    } else {
                        val client = remember(token, url) { ApiClient(url, token!!) }
                        val sel = selected
                        if (sel == null) {
                            AgentsScreen(
                                client = client, onOpenAgent = { selected = it }, onConfigureStt = {},
                                onDisconnect = {
                                    token = null; url = ""
                                    scopeLaunch { store.clear() }
                                },
                            )
                        } else {
                            ChatScreen(client = client, agent = sel, onBack = { selected = null }, onAgentUpdated = { selected = it })
                        }
                    }
                }
            }
        }
    }

    private val scope = kotlinx.coroutines.CoroutineScope(kotlinx.coroutines.Dispatchers.IO + kotlinx.coroutines.SupervisorJob())
    private fun scopeLaunch(block: suspend () -> Unit) { scope.launch { block() } }
}
