package org.praeus.dulynoted

import android.content.Context
import android.net.Uri
import android.util.Log
import com.google.android.gms.tasks.Tasks
import com.google.android.gms.wearable.DataClient
import com.google.android.gms.wearable.DataEvent
import com.google.android.gms.wearable.DataEventBuffer
import com.google.android.gms.wearable.DataItem
import com.google.android.gms.wearable.Wearable
import com.google.android.gms.wearable.WearableListenerService
import kotlin.concurrent.thread

/**
 * Receives notes from the watch app, even while this app is closed. The watch
 * writes each one as a Data Layer item at `/outbox/<uuid>`; this stores it
 * through [WatchBridge] and then deletes the item, which removes it from the
 * watch too.
 */
class WatchListenerService : WearableListenerService() {
  override fun onDataChanged(events: DataEventBuffer) {
    // Runs on a background thread; the buffer is valid until this returns.
    val items = events
      .filter { it.type == DataEvent.TYPE_CHANGED && isOutboxItem(it.dataItem) }
      .map { it.dataItem.freeze() }
    importAll(this, items)
  }

  companion object {
    private const val TAG = "WatchListener"
    private const val OUTBOX = "/outbox/"

    /**
     * Import anything still waiting in the outbox, such as an item whose
     * import failed earlier. Call when the app starts.
     */
    fun importPending(context: Context) {
      val app = context.applicationContext
      thread(name = "watch-outbox") {
        try {
          val client = Wearable.getDataClient(app)
          val uri = Uri.Builder().scheme("wear").path(OUTBOX).build()
          val buffer = Tasks.await(client.getDataItems(uri, DataClient.FILTER_PREFIX))
          val items = try {
            buffer.map { it.freeze() }
          } finally {
            buffer.release()
          }
          importAll(app, items)
        } catch (e: Exception) {
          // No Google Play services or Wear OS link on this phone: nothing to do.
          Log.i(TAG, "no watch outbox: $e")
        }
      }
    }

    private fun isOutboxItem(item: DataItem) = item.uri.path?.startsWith(OUTBOX) == true

    private fun importAll(context: Context, items: List<DataItem>) {
      if (items.isEmpty()) return
      val client = Wearable.getDataClient(context)
      val dataDir = context.dataDir.absolutePath
      for (item in items) {
        val key = item.uri.lastPathSegment ?: continue
        val json = item.data?.toString(Charsets.UTF_8) ?: ""
        val result = WatchBridge.importItem(dataDir, key, json)
        if (result == WatchBridge.FAILED) {
          Log.w(TAG, "could not import ${item.uri}; will retry")
          continue
        }
        try {
          Tasks.await(client.deleteDataItems(item.uri))
        } catch (e: Exception) {
          // Imported already; if it comes back, its key makes it a no-op.
          Log.w(TAG, "could not delete ${item.uri}: $e")
        }
      }
    }
  }
}
