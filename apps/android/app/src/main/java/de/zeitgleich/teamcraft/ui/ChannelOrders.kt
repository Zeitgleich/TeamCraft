package de.zeitgleich.teamcraft.ui

import android.content.Context
import de.zeitgleich.teamcraft.settings.LocalSettingChanges
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import uniffi.teamcraft_ffi.AppChannelRow
import uniffi.teamcraft_ffi.AppChannelSort
import uniffi.teamcraft_ffi.ConversationItem
import uniffi.teamcraft_ffi.chooseSpaceChannelSort
import uniffi.teamcraft_ffi.moveSpaceChannel
import uniffi.teamcraft_ffi.spaceChannelSort

/**
 * How each space's channels are sorted (#2720, #2721): newest first, by name, or the person's own
 * order. The same setting desktop and web keep, following the account (`sidebar.channel_orders`);
 * the rules are the core's (`channel_order`), this only stores the text they read and return.
 */
class ChannelOrders private constructor(context: Context) {
  private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
  private val state = MutableStateFlow(prefs.getString(KEY, "").orEmpty())

  val text: StateFlow<String> = state

  /** Stores [value]; a change of the user reaches the account. */
  fun set(value: String) {
    if (value == state.value) return
    prefs.edit().putString(KEY, value).apply()
    state.value = value
    LocalSettingChanges.changed()
  }

  fun sortOf(spaceId: String): AppChannelSort = spaceChannelSort(state.value, spaceId)

  /** Sorts [spaceId]'s channels by [sort]; [rows] are all of them ([channelRows]). */
  fun choose(spaceId: String, sort: AppChannelSort, rows: List<AppChannelRow>) =
    set(chooseSpaceChannelSort(state.value, spaceId, sort, rows))

  /**
   * Moves [id] one place [up] or down among [section] (the space's channels as listed), while the
   * space is in its own order. False when it can't (an end, or another sort).
   */
  fun move(spaceId: String, rows: List<AppChannelRow>, section: List<String>, id: String, up: Boolean): Boolean {
    val moved = moveSpaceChannel(state.value, spaceId, rows, section, id, up) ?: return false
    set(moved)
    return true
  }

  companion object {
    private const val FILE = "channel_orders"
    private const val KEY = "text"

    @Volatile private var maybeInstance: ChannelOrders? = null

    fun of(context: Context): ChannelOrders =
      maybeInstance ?: synchronized(this) { maybeInstance ?: ChannelOrders(context.applicationContext).also { maybeInstance = it } }
  }
}

/**
 * Every listed channel of [spaceId], favorites too, in the app's own order (by name): what the
 * core sorts and moves against, so channels shown in another section keep their place.
 */
fun channelRows(conversations: List<ConversationItem>, spaceId: String, lastActivity: Map<String, Long>): List<AppChannelRow> =
  conversations
    .filter { !it.isDirect && !it.isArchived && it.maybeSpaceId == spaceId }
    .distinctBy { it.id }
    .sortedWith(compareBy(String.CASE_INSENSITIVE_ORDER) { it.name })
    .map { AppChannelRow(it.id, it.name, lastActivity[it.id]) }
