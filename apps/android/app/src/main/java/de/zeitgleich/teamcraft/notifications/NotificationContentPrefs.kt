package de.zeitgleich.teamcraft.notifications

import android.content.Context
import android.util.Log
import de.zeitgleich.teamcraft.core.CoreRepository
import de.zeitgleich.teamcraft.security.AppLockPrefs
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.distinctUntilChanged
import uniffi.teamcraft_ffi.NotificationContent
import uniffi.teamcraft_ffi.TeamCraftException

/**
 * How much notifications show on this device: the content, the names only, or nothing but "New
 * message" (issue #314), within the workspace policy, whose last known value is kept here so every
 * notifier can ask without waiting for the core. [privacy] is the one answer for all of them
 * (#2823). A policy that was never read counts as the strictest.
 */
class NotificationContentPrefs(private val context: Context) {
  private val prefs = context.getSharedPreferences(FILE, Context.MODE_PRIVATE)
  private val state = MutableStateFlow(parse(prefs.getString(KEY_CONTENT, null)))
  private val maybeWorkspace = MutableStateFlow(prefs.getString(KEY_WORKSPACE, null)?.let(::parse))

  /** The device's own setting. */
  val content: StateFlow<NotificationContent> = state

  /** What the setting and the policy allow together, now and whenever it changes. */
  val allowed: Flow<NotificationContent> = combine(state, maybeWorkspace, NotificationPrivacy::allowed).distinctUntilChanged()

  /** What a notification posted now may show. */
  fun privacy(isVerified: Boolean = true): NotificationPrivacy =
    NotificationPrivacy.of(
      NotificationPrivacy.allowed(state.value, maybeWorkspace.value),
      AppLockPrefs.prefs(context).isEnabled,
      isVerified,
    )

  /** [privacy] after asking the core for the policy as it is now; the last known one if it can't say. */
  suspend fun currentPrivacy(core: CoreRepository): NotificationPrivacy {
    try {
      updateWorkspace(core.core().notificationContent().workspace)
    } catch (error: TeamCraftException) {
      Log.i(TAG, "notification policy not read: ${error.javaClass.simpleName}")
    } catch (error: IllegalStateException) {
      // Signed out.
      if (error is CancellationException) throw error
    }
    return privacy()
  }

  fun update(content: NotificationContent) {
    prefs.edit().putString(KEY_CONTENT, content.name).apply()
    state.value = content
  }

  /** The workspace policy as the core verified it. */
  fun updateWorkspace(workspace: NotificationContent) {
    if (maybeWorkspace.value == workspace) return
    prefs.edit().putString(KEY_WORKSPACE, workspace.name).apply()
    maybeWorkspace.value = workspace
  }

  /** Signed out: the next account's workspace has its own policy. */
  fun forgetWorkspace() {
    prefs.edit().remove(KEY_WORKSPACE).apply()
    maybeWorkspace.value = null
  }

  companion object {
    private const val FILE = "notification_content"
    private const val KEY_CONTENT = "content"
    private const val KEY_WORKSPACE = "workspace"
    private const val TAG = "TeamCraftNotify"

    /** Nothing stored: the default (content). A value this version doesn't know: the strictest. */
    fun parse(maybeStored: String?): NotificationContent {
      maybeStored ?: return NotificationContent.CONTENT
      return NotificationContent.entries.firstOrNull { it.name == maybeStored } ?: NotificationContent.NOTHING
    }
  }
}
