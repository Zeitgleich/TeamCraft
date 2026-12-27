package de.zeitgleich.teamcraft.ui

import android.content.Context
import android.content.Intent
import androidx.core.content.pm.ShortcutManagerCompat
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import de.zeitgleich.teamcraft.notifications.ConversationShortcuts
import de.zeitgleich.teamcraft.notifications.LaunchToken

/**
 * Direct share (issue #829): the notes and the recent conversations as sharing shortcuts, so the
 * system share sheet offers them directly (`res/xml/shortcuts.xml`). A shortcut's ID is the
 * conversation's, the same as the notification's conversation shortcut, which carries the same
 * category, so pushing one never takes the other's place away: [ConversationShortcuts] writes both,
 * and removes them.
 */
object ShareShortcuts {
  /** The `share-target` category of `res/xml/shortcuts.xml`. */
  const val CATEGORY = "de.zeitgleich.teamcraft.category.SHARE_TARGET"

  /** Most conversations offered; the share sheet shows only a few per app anyway. */
  const val MAX_TARGETS = 4

  /**
   * Conversations the launcher's app icon menu gets (#2061). Launchers show about four shortcuts, and
   * [AppShortcuts] takes the first [FIRST_CONVERSATION_RANK] places (new message, search).
   */
  const val MAX_LAUNCHER = 2

  /** The rank of the first conversation: the app's own shortcuts rank before it, the launcher shows lower ranks first. */
  const val FIRST_CONVERSATION_RANK = 2

  /**
   * Tells the system the user shared to this conversation, so it ranks it higher next time. Off the
   * main thread: every shortcut call waits for the system's shortcut service, which can take seconds
   * while it is busy (the share sheet asking it at the same time); on the main thread that froze the
   * share picker until Android killed the app (ANR).
   */
  suspend fun reportUsed(context: Context, conversationId: String) {
    withContext(Dispatchers.IO) { runCatching { ShortcutManagerCompat.reportShortcutUsed(context, conversationId) } }
  }

  /**
   * The conversation a share sheet shortcut picked, if any. Any app can put an ID into a share;
   * it only preselects where the composer opens, and only among the user's share targets.
   */
  fun targetOf(intent: Intent): String? =
    runCatching { intent.getStringExtra(ShortcutManagerCompat.EXTRA_SHORTCUT_ID) }
      .getOrNull()
      ?.takeIf(LaunchToken::isConversationId)
}
