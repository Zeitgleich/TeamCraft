package de.zeitgleich.teamcraft.notifications

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import de.zeitgleich.teamcraft.settings.LocalSettingChanges

/**
 * "Count muted conversations" (docs/unread-model.md §7.8), as on desktop and web: kept here for the
 * switch and the settings sync, which hands it to the account; the core reads it there and counts
 * the badge by it. Off by default: a muted conversation adds only its mentions.
 */
class BadgePrefs private constructor(context: Context) {
  private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
  private val countsMuted = MutableStateFlow(prefs.getBoolean(KEY_COUNTS_MUTED, false))

  val countsMutedConversations: StateFlow<Boolean> = countsMuted

  fun setCountsMutedConversations(isCounted: Boolean) {
    prefs.edit().putBoolean(KEY_COUNTS_MUTED, isCounted).apply()
    countsMuted.value = isCounted
    LocalSettingChanges.changed()
  }

  companion object {
    private const val FILE = "badge"
    private const val KEY_COUNTS_MUTED = "counts_muted_conversations"

    @Volatile private var maybeInstance: BadgePrefs? = null

    /** One per process, so the switch and the sync see the same value. */
    fun prefs(context: Context): BadgePrefs =
      maybeInstance ?: synchronized(this) { maybeInstance ?: BadgePrefs(context.applicationContext).also { maybeInstance = it } }
  }
}
