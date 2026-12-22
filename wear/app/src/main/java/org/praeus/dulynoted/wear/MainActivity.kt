package org.praeus.dulynoted.wear

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.os.Bundle
import android.speech.RecognizerIntent
import androidx.activity.ComponentActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.result.ActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.core.splashscreen.SplashScreen.Companion.installSplashScreen
import androidx.wear.compose.material3.AppScaffold
import androidx.wear.compose.material3.Button
import androidx.wear.compose.material3.ConfirmationDialog
import androidx.wear.compose.material3.FailureConfirmationDialog
import androidx.wear.compose.material3.Icon
import androidx.wear.compose.material3.ScreenScaffold
import androidx.wear.compose.material3.SuccessConfirmationDialog
import androidx.wear.compose.material3.Text
import androidx.wear.compose.ui.tooling.preview.WearPreviewDevices
import androidx.wear.input.RemoteInputIntentHelper
import kotlinx.coroutines.launch
import org.praeus.dulynoted.R
import org.praeus.dulynoted.wear.theme.DulyNotedTheme

/**
 * New note: one button that opens the watch's speech input and sends what was
 * said to the phone app. Opened from the tile with [EXTRA_DICTATE], it starts
 * listening straight away.
 */
class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        installSplashScreen()
        super.onCreate(savedInstanceState)
        val dictateNow = savedInstanceState == null && intent.getBooleanExtra(EXTRA_DICTATE, false)
        setContent { NewNoteScreen(dictateNow) }
    }

    companion object {
        /** Start speech input as soon as the screen opens. */
        const val EXTRA_DICTATE = "dictate"
    }
}

/** The confirmation on screen, if any. */
private enum class Status {
    Idle,

    /** Queued, and the phone is connected to take it. */
    Saved,

    /** Queued on the watch until the phone is in reach. */
    Waiting,
    NotSaved,
}

/** How long a confirmation stays on screen. */
private const val CONFIRMATION_MS = 1500L

private const val REMOTE_INPUT_KEY = "note"

@Composable
fun NewNoteScreen(dictateNow: Boolean = false) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val haptics = LocalHapticFeedback.current
    var status by remember { mutableStateOf(Status.Idle) }

    fun send(text: String?) {
        if (text.isNullOrBlank()) return
        scope.launch {
            val saved = Outbox.createNote(context, text)
            status = when {
                !saved -> Status.NotSaved
                Outbox.phoneConnected(context) -> Status.Saved
                else -> Status.Waiting
            }
            haptics.performHapticFeedback(if (saved) HapticFeedbackType.Confirm else HapticFeedbackType.Reject)
        }
    }

    // Keyboard input, for watches without a speech recognizer.
    val keyboard = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result: ActivityResult ->
        val data = result.data
        if (result.resultCode == Activity.RESULT_OK && data != null) {
            send(android.app.RemoteInput.getResultsFromIntent(data)?.getCharSequence(REMOTE_INPUT_KEY)?.toString())
        }
    }
    val speech = rememberLauncherForActivityResult(
        ActivityResultContracts.StartActivityForResult()
    ) { result: ActivityResult ->
        if (result.resultCode == Activity.RESULT_OK) {
            send(result.data?.getStringArrayListExtra(RecognizerIntent.EXTRA_RESULTS)?.firstOrNull())
        }
    }

    fun dictate() {
        val intent = Intent(RecognizerIntent.ACTION_RECOGNIZE_SPEECH).apply {
            putExtra(RecognizerIntent.EXTRA_LANGUAGE_MODEL, RecognizerIntent.LANGUAGE_MODEL_FREE_FORM)
        }
        try {
            speech.launch(intent)
        } catch (e: ActivityNotFoundException) {
            keyboard.launch(keyboardIntent(context.getString(R.string.new_note)))
        }
    }

    var dictated by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(dictateNow) {
        if (dictateNow && !dictated) {
            dictated = true
            dictate()
        }
    }

    NewNoteContent(status = status, onClick = ::dictate, onConfirmed = { status = Status.Idle })
}

private fun keyboardIntent(label: String): Intent {
    val remoteInput = android.app.RemoteInput.Builder(REMOTE_INPUT_KEY).setLabel(label).build()
    return RemoteInputIntentHelper.createActionRemoteInputIntent().also {
        RemoteInputIntentHelper.putRemoteInputsExtra(it, listOf(remoteInput))
    }
}

@Composable
private fun NewNoteContent(status: Status, onClick: () -> Unit, onConfirmed: () -> Unit) {
    DulyNotedTheme {
        AppScaffold {
            ScreenScaffold {
                Box(
                    modifier = Modifier.fillMaxSize().padding(24.dp),
                    contentAlignment = Alignment.Center,
                ) {
                    Button(
                        onClick = onClick,
                        modifier = Modifier.fillMaxWidth(),
                    ) {
                        Text(
                            text = stringResource(R.string.new_note),
                            modifier = Modifier.fillMaxWidth(),
                            textAlign = TextAlign.Center,
                        )
                    }
                }
            }
            SuccessConfirmationDialog(
                visible = status == Status.Saved,
                onDismissRequest = onConfirmed,
                curvedText = null,
                durationMillis = CONFIRMATION_MS,
            )
            ConfirmationDialog(
                visible = status == Status.Waiting,
                onDismissRequest = onConfirmed,
                curvedText = null,
                durationMillis = CONFIRMATION_MS,
            ) {
                Icon(
                    painter = painterResource(R.drawable.ic_waiting),
                    contentDescription = stringResource(R.string.waiting),
                    modifier = Modifier.size(64.dp),
                )
            }
            FailureConfirmationDialog(
                visible = status == Status.NotSaved,
                onDismissRequest = onConfirmed,
                curvedText = null,
                durationMillis = CONFIRMATION_MS,
            )
        }
    }
}

@WearPreviewDevices
@Composable
fun NewNotePreview() {
    NewNoteContent(status = Status.Idle, onClick = {}, onConfirmed = {})
}
