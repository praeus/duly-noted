package org.praeus.dulynoted

/** The Rust side of model downloads (src-tauri/src/downloads.rs). */
object DownloadBridge {
  init {
    System.loadLibrary("duly_noted_lib")
  }

  /** No download under way. */
  const val NONE = -1
  /** Downloading, but how much is left is not known. */
  const val UNKNOWN = -2
  /** There will be no more progress: stop asking. */
  const val STOPPED = -3

  /**
   * Block until the progress of the model downloads changes, and return it:
   * a percentage or one of the constants above. The first call returns once
   * there is a download. For one thread only.
   */
  @JvmStatic
  external fun nextProgress(): Int
}
