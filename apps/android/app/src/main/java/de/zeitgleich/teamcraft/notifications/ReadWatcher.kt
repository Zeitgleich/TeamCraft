package de.zeitgleich.teamcraft.notifications

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import de.zeitgleich.teamcraft.core.Attention
import de.zeitgleich.teamcraft.core.AttentionChange
import de.zeitgleich.teamcraft.core.RowChange

/**
 * Removes a conversation's notification as soon as the core reports it read (on another device,
 * synced through the gateway), without waiting for the `dismiss` push, and keeps the summary
 * notification's number on the core's app badge. Follows [Attention]'s changed rows, so it reads
 * nothing itself and runs only while [Attention] does (the foreground, and once per push).
 */
class ReadWatcher(
  private val attention: Attention,
  private val notifier: MessageNotifier,
  private val scope: CoroutineScope,
) {
  fun start() {
    scope.launch { attention.changed.collect(::apply) }
    scope.launch {
      attention.totals.collect { maybeTotals -> maybeTotals?.let { notifier.updateBadge(it.appBadge.toInt()) } }
    }
  }

  private fun apply(change: AttentionChange) {
    ReadTransitions.becameRead(change.rows, notifier.shownConversationIds()).forEach(notifier::dismiss)
    // A "New message" for a wake-up that never opened names no conversation: once everything is
    // read, it stood for something read too.
    if (ReadTransitions.isAllRead(change)) notifier.cancelUnreadable()
  }
}

/** Pure, unit-tested: which shown conversations were just read. */
object ReadTransitions {
  /**
   * Conversations with a notification whose row showed a number before and shows none now. A row
   * not read before is left alone: the store may not have the pushed message yet.
   */
  fun becameRead(changes: List<RowChange>, shown: Set<String>): Set<String> =
    changes
      .filter { it.after.conversationId in shown && it.maybeBefore?.maybeBadge != null && it.after.maybeBadge == null }
      .mapTo(mutableSetOf()) { it.after.conversationId }

  /** Something showed a number before and nothing does now. */
  fun isAllRead(change: AttentionChange): Boolean = change.wasAnyUnread && !change.isAnyUnread
}
