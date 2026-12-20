package org.praeus.dulynoted.wear.tile

import androidx.concurrent.futures.CallbackToFutureAdapter
import androidx.wear.protolayout.ActionBuilders
import androidx.wear.protolayout.ModifiersBuilders
import androidx.wear.protolayout.ResourceBuilders
import androidx.wear.protolayout.TimelineBuilders
import androidx.wear.protolayout.material3.materialScope
import androidx.wear.protolayout.material3.primaryLayout
import androidx.wear.protolayout.material3.text
import androidx.wear.protolayout.material3.textButton
import androidx.wear.protolayout.modifiers.LayoutModifier
import androidx.wear.protolayout.modifiers.contentDescription
import androidx.wear.protolayout.types.layoutString
import androidx.wear.tiles.RequestBuilders
import androidx.wear.tiles.TileBuilders
import androidx.wear.tiles.TileService
import com.google.common.util.concurrent.ListenableFuture
import org.praeus.dulynoted.R
import org.praeus.dulynoted.wear.MainActivity

private const val RESOURCES_VERSION = "1"

/** A tile with one button: New note, which opens speech input. */
class NewNoteTileService : TileService() {
    override fun onTileRequest(
        requestParams: RequestBuilders.TileRequest
    ): ListenableFuture<TileBuilders.Tile> = immediate {
        val label = getString(R.string.new_note)
        val newNote = ModifiersBuilders.Clickable.Builder()
            .setId("new_note")
            .setOnClick(
                ActionBuilders.LaunchAction.Builder()
                    .setAndroidActivity(
                        ActionBuilders.AndroidActivity.Builder()
                            .setPackageName(packageName)
                            .setClassName(MainActivity::class.java.name)
                            .addKeyToExtraMapping(
                                MainActivity.EXTRA_DICTATE,
                                ActionBuilders.booleanExtra(true),
                            )
                            .build()
                    )
                    .build()
            )
            .build()
        val layout = materialScope(this, requestParams.deviceConfiguration) {
            primaryLayout(
                mainSlot = {
                    textButton(
                        onClick = newNote,
                        modifier = LayoutModifier.contentDescription(label),
                        labelContent = { text(label.layoutString) },
                    )
                },
            )
        }
        TileBuilders.Tile.Builder()
            .setResourcesVersion(RESOURCES_VERSION)
            .setTileTimeline(TimelineBuilders.Timeline.fromLayoutElement(layout))
            .build()
    }

    @Deprecated("Superseded upstream; still called by the system.")
    override fun onTileResourcesRequest(
        requestParams: RequestBuilders.ResourcesRequest
    ): ListenableFuture<ResourceBuilders.Resources> = immediate {
        ResourceBuilders.Resources.Builder().setVersion(RESOURCES_VERSION).build()
    }
}

private fun <T> immediate(value: () -> T): ListenableFuture<T> =
    CallbackToFutureAdapter.getFuture { completer ->
        completer.set(value())
        "immediate"
    }
