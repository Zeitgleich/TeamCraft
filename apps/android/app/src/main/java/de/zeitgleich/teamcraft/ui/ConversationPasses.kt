package de.zeitgleich.teamcraft.ui

import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.buffer
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.onEach
import de.zeitgleich.teamcraft.core.RevisionMemo

/**
 * One conversation's screen reads again only when a store change concerns it (issue #2533).
 *
 * The screen read its messages, their extras, the snapshot, pins, unseen reactions and older history
 * again on every change of the store, whichever conversation changed: a busy channel elsewhere made
 * the open chat read and decode all of it about once a second. On every change this asks where the
 * conversation stands ([revisionOf], a getter that never waits:
 * [de.zeitgleich.teamcraft.core.StoreChanges.conversationRevision]); [fullPass] runs only when that
 * moved since the last pass that read everything ([RevisionMemo]), and [quickPass] (what lives
 * outside the store, a few small records) runs on the other changes. [rereads] asks for a full pass
 * whatever the revision says (the reader came back to the newest messages).
 *
 * The revision is taken before the reads, so a write that lands while they run moves it and the
 * next change reads again. An unknown revision (the core is opening, or the call failed) and a
 * pass whose reads failed ([fullPass] returns `false`) keep nothing: the next change reads in full.
 * One pass after another: a change that comes during one is looked at once it ended, the newest only.
 */
suspend fun <R : Any> runConversationPasses(
  changes: Flow<*>,
  revisionOf: () -> R?,
  rereads: Flow<*> = emptyFlow<Unit>(),
  quickPass: suspend () -> Unit = {},
  fullPass: suspend () -> Boolean,
) {
  val memo = RevisionMemo<R>()
  // Without a buffer: a change waits for the pass before it, and the store's own flow keeps only
  // the newest of those that come meanwhile.
  merge(changes, rereads.onEach { memo.forget() }).buffer(0).collect {
    val reading = memo.readAt(revisionOf())
    if (reading == null) {
      quickPass()
      return@collect
    }
    memo.settle(reading, fullPass())
  }
}
