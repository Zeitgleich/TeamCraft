package de.zeitgleich.teamcraft.ui

import kotlinx.coroutines.flow.Flow

/**
 * One conversation's screen reads again only when a store change concerns it (issue #2533).
 *
 * The screen read its messages, their extras, the snapshot, pins, unseen reactions and older history
 * again on every change of the store, whichever conversation changed: a busy channel elsewhere made
 * the open chat read and decode all of it about once a second. On every change this asks the core
 * where the conversation stands ([revisionOf], a cheap getter: `TeamCraft.conversationRevision`);
 * [fullPass] runs only when that moved since the last pass that read everything, and [quickPass]
 * (what lives outside the store, a few small records) runs on the other changes.
 *
 * The revision is taken before the reads, so a write that lands while they run moves it and the
 * next change reads again. An unknown revision (the core is opening, or the call failed) and a
 * pass whose reads failed ([fullPass] returns `false`) keep nothing: the next change reads in full.
 */
suspend fun <R : Any> runConversationPasses(
  changes: Flow<*>,
  revisionOf: suspend () -> R?,
  quickPass: suspend () -> Unit = {},
  fullPass: suspend () -> Boolean,
) {
  var maybeRead: R? = null
  changes.collect {
    val maybeRevision = revisionOf()
    if (maybeRevision != null && maybeRevision == maybeRead) {
      quickPass()
      return@collect
    }
    val isRead = fullPass()
    maybeRead = maybeRevision.takeIf { isRead }
  }
}
