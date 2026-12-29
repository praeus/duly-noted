package org.praeus.dulynoted

import android.os.Bundle
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    WatchListenerService.importPending(this)
    ModelDownloadService.follow(this)
  }
}
