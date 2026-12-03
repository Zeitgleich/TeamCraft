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
 * the open chat read and decode all of it about once a second. On every value of [changes]
 * ([de.zeitgleich.teamcraft.core.StoreChanges.conversationPasses]: the conversation's moves, and
 * every other change paced) this takes where the conversation stands ([revisionOf], in memory:
 * [de.zeitgleich.teamcraft.core.StoreChanges.conversationVersion]); [fullPass] runs only when that
 * moved since the last pass that read everything ([RevisionMemo]). Otherwise [names] reads what
 * shows people's presence and status when only that moved, and [quickPass] (what lives outside the
 * store) runs. [rereads] asks for a full pass whatever the revision says (the reader came back to
 * the newest messages).
 *
 * The revisions are taken before the reads, so a write that lands while they run moves them and the
 * next change reads again. An unknown revision (`null`) and a pass whose reads failed (it returns
 * `false`) keep nothing: the next change reads again. A full pass covers the names. One pass after
 * another: a change that comes during one is looked at once it ended, the newest only.
 */
suspend fun <R : Any> runConversationPasses(
  changes: Flow<*>,
  revisionOf: () -> R?,
  rereads: Flow<*> = emptyFlow<Unit>(),
  names: NamesPass? = null,
  quickPass: suspend () -> Unit = {},
  fullPass: suspend () -> Boolean,
) {
  val memo = RevisionMemo<R>()
  val namesMemo = RevisionMemo<Any>()
  // Without a buffer: a change waits for the pass before it, and the store's own flow keeps only
  // the newest of those that come meanwhile.
  merge(changes, rereads.onEach { memo.forget() }).buffer(0).collect {
    val reading = memo.readAt(revisionOf())
    val maybeNamesReading = names?.let { namesMemo.readAt(it.revisionOf()) }
    if (reading != null) {
      val isRead = fullPass()
      memo.settle(reading, isRead)
      maybeNamesReading?.let { namesMemo.settle(it, isRead) }
      return@collect
    }
    if (names != null && maybeNamesReading != null) namesMemo.settle(maybeNamesReading, names.pass())
    quickPass()
  }
}

/**
 * What a conversation's screen reads when only people's presence or custom status moved
 * ([de.zeitgleich.teamcraft.core.StoreChanges.presence]): [revisionOf] says where that stands, and
 * [pass] reads what shows it (the names, the header), `false` when a read failed.
 */
class NamesPass(val revisionOf: () -> Any?, val pass: suspend () -> Boolean)
