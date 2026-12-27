package de.zeitgleich.teamcraft.notifications

import android.app.NotificationManager
import android.content.Context
import android.os.Bundle
import androidx.core.app.NotificationCompat
import de.zeitgleich.teamcraft.core.CoreRepository
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.launch
import uniffi.teamcraft_ffi.NotificationContent

/**
 * Starts a notification worded within `privacy` ([NotificationContentPrefs.privacy]). Every
 * notification starts here or with [namelessNotification]
 * (`scripts/check-notification-policy.py`), so none is written without deciding what it may show;
 * how much that was stays on it, for [NotificationLimits].
 */
fun limitedNotification(context: Context, channel: String, privacy: NotificationPrivacy): NotificationCompat.Builder =
  notificationShowing(context, channel, privacy.content)

/** Starts a notification that names nobody and nothing, whatever the policy says. */
fun namelessNotification(context: Context, channel: String): NotificationCompat.Builder =
  notificationShowing(context, channel, NotificationContent.NOTHING)

private fun notificationShowing(context: Context, channel: String, shown: NotificationContent) =
  NotificationCompat.Builder(context, channel).addExtras(Bundle().apply { putInt(NotificationLimits.EXTRA_SHOWN, shown.ordinal) })

/**
 * Keeps what is in the shade within the policy: when the workspace policy, the device's setting or
 * the app lock gets stricter, the message notifications are worded again and the others that show more are taken
 * down, also after a restart. Calls reword their own ([de.zeitgleich.teamcraft.calls]): one that
 * rings or runs keeps its notification.
 */
class NotificationLimits(
  private val context: Context,
  private val core: CoreRepository,
  private val contentPrefs: NotificationContentPrefs,
  private val notifier: MessageNotifier,
  private val scope: CoroutineScope,
) {
  fun start() {
    // The policy is part of what every screen reads; the first value is no change.
    scope.launch { core.storeChanges.shared.drop(1).collect { contentPrefs.currentPrivacy(core) } }
    scope.launch {
      // The first value is what the last run left: messages are worded again only if they show more.
      val isMessageWordier = takeDownWordier()
      if (isMessageWordier) notifier.repostAll()
      contentPrefs.allowed.drop(1).collect { apply() }
    }
  }

  /** The setting, the policy or the app lock changed: what shows follows. */
  fun apply() {
    takeDownWordier()
    notifier.repostAll()
  }

  /** Takes down what shows more than is allowed now; whether a message notification does. */
  private fun takeDownWordier(): Boolean {
    val allowed = contentPrefs.privacy().content
    val system = context.getSystemService(NotificationManager::class.java) ?: return false
    val active = runCatching { system.activeNotifications }.getOrNull() ?: return false
    val (messages, others) = active
      .filter { it.notification.channelId !in REWORDED_CHANNELS }
      .filter { showsMore(it.notification.extras.getInt(EXTRA_SHOWN, NotificationContent.NOTHING.ordinal), allowed) }
      .partition { it.id in MessageNotifier.REPOSTED_IDS }
    others.forEach { system.cancel(it.tag, it.id) }
    return messages.isNotEmpty()
  }

  companion object {
    /** [NotificationContent.ordinal] of what a notification was worded with. */
    const val EXTRA_SHOWN = "teamcraft.shown"
    private val REWORDED_CHANNELS = setOf(NotificationChannels.CALLS, NotificationChannels.INCOMING_CALLS)

    /** The enum goes from most to least shown. */
    fun showsMore(shown: Int, allowed: NotificationContent): Boolean = shown < allowed.ordinal
  }
}
