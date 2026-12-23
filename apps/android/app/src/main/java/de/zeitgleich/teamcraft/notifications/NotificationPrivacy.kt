package de.zeitgleich.teamcraft.notifications

import android.content.Context
import de.zeitgleich.teamcraft.core.CoreRepository
import de.zeitgleich.teamcraft.security.AppLockPrefs
import kotlinx.coroutines.CancellationException
import uniffi.teamcraft_ffi.NotificationContent
import uniffi.teamcraft_ffi.TeamCraftException

/**
 * What a message notification may show: the device's setting ([NotificationContentPrefs]), capped
 * at the sender while the app lock is on. With the app lock on the chats open only after the
 * device's biometrics or screen lock, so the notification names who wrote but not what, and offers
 * no actions or launcher shortcut that would reach into the locked app. The lines are still
 * remembered (sealed), so the notification shows them again once the lock or setting allows it.
 * Calls, test pushes, withdrawals and the badge are not affected.
 */
data class MessagePrivacy(
  /** How much of the conversation the notification shows. */
  val content: NotificationContent,
  /** Reply and mark read: only for a verified conversation the notification names. */
  val offersActions: Boolean,
  /** The conversation shortcut, which carries the conversation's or sender's name. */
  val pushesShortcut: Boolean,
) {
  val showsContent: Boolean get() = content == NotificationContent.CONTENT
  val showsNames: Boolean get() = content != NotificationContent.NOTHING

  companion object {
    fun of(device: NotificationContent, isAppLockOn: Boolean, isVerified: Boolean): MessagePrivacy {
      val content = if (isAppLockOn && device == NotificationContent.CONTENT) NotificationContent.SENDER_ONLY else device
      val showsNames = content != NotificationContent.NOTHING
      return MessagePrivacy(
        content = content,
        offersActions = showsNames && isVerified && !isAppLockOn,
        pushesShortcut = showsNames && !isAppLockOn,
      )
    }

    /**
     * For a notification this device words itself, without a wake-up the core opened: the stricter of
     * the device's setting and the workspace policy, the strictest when the policy can't be read.
     */
    fun limited(device: NotificationContent, maybeWorkspace: NotificationContent?, isAppLockOn: Boolean): MessagePrivacy =
      of(stricter(device, maybeWorkspace ?: NotificationContent.NOTHING), isAppLockOn, isVerified = true)

    /** [limited] as things stand now, for the user's own and the calendar's reminders. */
    suspend fun ofReminders(context: Context, core: CoreRepository, device: NotificationContent): MessagePrivacy {
      val maybeWorkspace = try {
        core.core().notificationContent().workspace
      } catch (error: TeamCraftException) {
        null
      } catch (error: IllegalStateException) {
        if (error is CancellationException) throw error
        null
      }
      return limited(device, maybeWorkspace, AppLockPrefs.prefs(context).isEnabled)
    }

    /** The summary's lines: conversation or sender names, none when names are hidden. */
    fun summaryLines(privacy: MessagePrivacy, conversations: Collection<ConversationNotification>): List<String> =
      if (!privacy.showsNames) {
        emptyList()
      } else {
        conversations.map { entry -> entry.maybeTitle ?: entry.lines.lastOrNull { !it.isOwn }?.senderName.orEmpty() }
      }
  }
}

/** The one that shows less; the enum goes from most to least shown. */
fun stricter(device: NotificationContent, workspace: NotificationContent): NotificationContent =
  if (workspace.ordinal > device.ordinal) workspace else device
