package org.praeus.dulynoted

/** The Rust side of the watch link (src-tauri/src/watch.rs). */
object WatchBridge {
  init {
    System.loadLibrary("duly_noted_lib")
  }

  /** Item handled: stored, or nothing to do. Delete it from the Data Layer. */
  const val DONE = 1
  const val NOTHING_TO_DO = 0
  /** The database failed: keep the item and try again later. */
  const val FAILED = -1

  /**
   * Apply one watch outbox item: [json] is its data, [key] its id (so an
   * item delivered twice counts once), [dataDir] the app's data directory,
   * where Tauri keeps the database.
   */
  @JvmStatic
  external fun importItem(dataDir: String, key: String, json: String): Int
}
