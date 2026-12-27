package de.zeitgleich.teamcraft.notifications

import uniffi.teamcraft_ffi.NotificationContent

/**
 * What a notification may show, whatever it is about: the stricter of the device's setting and the
 * workspace policy ([NotificationContentPrefs]), capped at the names while the app lock is on. With
 * the app lock on the chats open only after the device's biometrics or screen lock, so the
 * notification names who wrote but not what, and offers no actions or launcher shortcut that would
 * reach into the locked app. A message's lines are still remembered (sealed), so the notification
 * shows them again once the lock or setting allows it.
 */
data class NotificationPrivacy(
  /** How much the notification shows. */
  val content: NotificationContent,
  /** Reply, mark read and other answers: only for a verified conversation the notification names. */
  val offersActions: Boolean,
  /** The conversation shortcut, which carries the conversation's or sender's name. */
  val pushesShortcut: Boolean,
) {
  val showsContent: Boolean get() = content == NotificationContent.CONTENT
  val showsNames: Boolean get() = content != NotificationContent.NOTHING

  companion object {
    /** [allowed] is what the setting and the policy leave ([allowed]). */
    fun of(allowed: NotificationContent, isAppLockOn: Boolean, isVerified: Boolean): NotificationPrivacy {
      val content = if (isAppLockOn) stricter(allowed, NotificationContent.SENDER_ONLY) else allowed
      val showsNames = content != NotificationContent.NOTHING
      return NotificationPrivacy(
        content = content,
        offersActions = showsNames && isVerified && !isAppLockOn,
        pushesShortcut = showsNames && !isAppLockOn,
      )
    }

    /** The stricter of the two; the strictest while the workspace policy was never read. */
    fun allowed(device: NotificationContent, maybeWorkspace: NotificationContent?): NotificationContent =
      stricter(device, maybeWorkspace ?: NotificationContent.NOTHING)

    /** The one that shows less; the enum goes from most to least shown. */
    private fun stricter(one: NotificationContent, other: NotificationContent): NotificationContent =
      if (other.ordinal > one.ordinal) other else one

    /** The summary's lines: conversation or sender names, none when names are hidden. */
    fun summaryLines(privacy: NotificationPrivacy, conversations: Collection<ConversationNotification>): List<String> =
      if (!privacy.showsNames) {
        emptyList()
      } else {
        conversations.map { entry -> entry.maybeTitle ?: entry.lines.lastOrNull { !it.isOwn }?.senderName.orEmpty() }
      }
  }
}
