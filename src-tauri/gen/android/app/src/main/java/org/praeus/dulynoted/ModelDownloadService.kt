package org.praeus.dulynoted

import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import android.util.Log
import androidx.core.app.NotificationChannelCompat
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import kotlin.concurrent.thread

/**
 * Keeps model downloads running with the screen off or in another app, and
 * shows their progress in a notification. The download itself is in Rust;
 * this runs for as long as there is one (see [follow]).
 *
 * Everything but the waiting happens on the main thread.
 */
class ModelDownloadService : Service() {
  private var wakeLock: PowerManager.WakeLock? = null

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    starting = false
    // Always, even if the download has ended by now: Android ends an app
    // whose service was started for this and does not do it.
    try {
      ServiceCompat.startForeground(
        this,
        NOTIFICATION_ID,
        notification(this, progress),
        ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
      )
    } catch (e: Exception) {
      Log.w(TAG, "could not run in the foreground: $e")
      stopSelf()
      return START_NOT_STICKY
    }
    running = this
    if (progress == DownloadBridge.NONE) {
      stop()
      return START_NOT_STICKY
    }
    if (wakeLock == null) {
      // With the screen off the processor would sleep between packets.
      wakeLock = getSystemService(PowerManager::class.java)
        .newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "dulynoted:model-download")
        .apply { acquire(MAX_WAKE_MS) }
    }
    return START_NOT_STICKY
  }

  /** Android allows this kind of service six hours a day in the background. */
  override fun onTimeout(startId: Int, fgsType: Int) {
    Log.w(TAG, "out of background time")
    stop()
  }

  override fun onDestroy() {
    if (running === this) running = null
    wakeLock?.let { if (it.isHeld) it.release() }
    wakeLock = null
    super.onDestroy()
  }

  private fun stop() {
    if (running === this) running = null
    ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    stopSelf()
  }

  companion object {
    private const val TAG = "ModelDownload"
    private const val CHANNEL = "model-downloads"
    /** The reminders' ids are random; this one only has to stay the same. */
    private const val NOTIFICATION_ID = 0x6d6f64
    private const val MAX_WAKE_MS = 6 * 60 * 60 * 1000L

    private var following = false
    private var progress = DownloadBridge.NONE
    private var running: ModelDownloadService? = null
    /** Asked for, but not started yet. */
    private var starting = false

    /** Run the service whenever a model downloads. Call when the app starts. */
    fun follow(context: Context) {
      if (following) return
      following = true
      val app = context.applicationContext
      val main = Handler(Looper.getMainLooper())
      thread(name = "model-downloads", isDaemon = true) {
        while (true) {
          val next = DownloadBridge.nextProgress()
          if (next == DownloadBridge.STOPPED) break
          main.post { show(app, next) }
        }
      }
    }

    private fun show(context: Context, next: Int) {
      progress = next
      val service = running
      if (next == DownloadBridge.NONE) {
        // One that is still starting stops itself.
        service?.stop()
      } else if (service != null) {
        update(context)
      } else if (!starting) {
        try {
          ContextCompat.startForegroundService(
            context,
            Intent(context, ModelDownloadService::class.java),
          )
          starting = true
        } catch (e: IllegalStateException) {
          // Not allowed while the app is in the background. The download
          // goes on for as long as Android lets it; the next change of
          // progress tries again.
          Log.w(TAG, "could not start: $e")
        }
      }
    }

    private fun update(context: Context) {
      try {
        NotificationManagerCompat.from(context)
          .notify(NOTIFICATION_ID, notification(context, progress))
      } catch (e: SecurityException) {
        // Notifications are not allowed; the service runs without.
      }
    }

    private fun notification(context: Context, progress: Int): Notification {
      NotificationManagerCompat.from(context).createNotificationChannel(
        NotificationChannelCompat.Builder(CHANNEL, NotificationManagerCompat.IMPORTANCE_LOW)
          .setName(context.getString(R.string.downloads_channel))
          .build()
      )
      val open = PendingIntent.getActivity(
        context,
        0,
        Intent(context, MainActivity::class.java),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
      return NotificationCompat.Builder(context, CHANNEL)
        .setSmallIcon(R.drawable.ic_stat_note)
        .setContentTitle(context.getString(R.string.downloading_model))
        .setProgress(100, progress.coerceAtLeast(0), progress < 0)
        .setContentText(if (progress < 0) null else "$progress%")
        .setContentIntent(open)
        .setCategory(NotificationCompat.CATEGORY_PROGRESS)
        .setOngoing(true)
        .setOnlyAlertOnce(true)
        .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
        .build()
    }
  }
}
