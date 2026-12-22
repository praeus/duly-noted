package org.praeus.dulynoted.wear

import android.content.Context
import android.util.Log
import com.google.android.gms.wearable.PutDataRequest
import com.google.android.gms.wearable.Wearable
import java.util.UUID
import kotlinx.coroutines.tasks.await
import org.json.JSONObject

/**
 * Requests for the phone app, as Wearable Data Layer items at
 * `/outbox/<uuid>` holding JSON. The Data Layer keeps them on the watch until
 * the phone is in reach; the phone app stores each one and deletes it.
 */
object Outbox {
    private const val TAG = "Outbox"
    const val PATH = "/outbox/"

    /** Queue a new note for the phone. False if it could not be queued. */
    suspend fun createNote(context: Context, text: String): Boolean {
        val json = JSONObject()
            .put("op", "create")
            .put("text", text.trim())
            .put("created_at", System.currentTimeMillis())
        val request = PutDataRequest.create(PATH + UUID.randomUUID())
            .setData(json.toString().toByteArray(Charsets.UTF_8))
            .setUrgent()
        return try {
            Wearable.getDataClient(context).putDataItem(request).await()
            true
        } catch (e: Exception) {
            Log.w(TAG, "could not queue the note", e)
            false
        }
    }

    /** Whether a phone is connected now, so a queued note goes out at once. */
    suspend fun phoneConnected(context: Context): Boolean = try {
        Wearable.getNodeClient(context).connectedNodes.await().isNotEmpty()
    } catch (e: Exception) {
        Log.w(TAG, "could not look for the phone", e)
        false
    }
}
