package de.zeitgleich.teamcraft.core

import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.update
import uniffi.teamcraft_ffi.ConversationRevision

/**
 * The store's changes as each reader needs them (issue #2533): the one place that turns the core's
 * change reports into the streams the app follows.
 *
 * The core reports every committed write of the store as one change ([any]); a busy channel makes
 * that thirty a second. Most readers show one conversation, or what every screen shows (people,
 * spaces, the workspace, custom emoji, transfers): they follow [conversation] or [shared], which ask
 * the core where that part of the store stands (`TeamCraft.conversationRevision`, `sharedRevision`:
 * getters over memory that never wait) and emit only when it moved. [any] is for readers of what the
 * revisions don't count: the chat list and its unread counts, typing, calls, join requests and other
 * state the core keeps in memory.
 *
 * The revisions come from the core open now ([CoreRepository]), never by opening or waiting for
 * one. A revision that can't be told (no core open, the engine stopped or opening again) counts as
 * moved: the reader reads, as on every change before.
 */
class StoreChanges(
  /** Where [conversationId]'s screen stands in the open core; `null` when it can't tell now. */
  private val conversationRevisionOf: (conversationId: String) -> ConversationRevision?,
  /** Where what every screen may read stands in the open core; `null` when it can't tell now. */
  private val sharedRevisionOf: () -> ULong?,
) {
  private val counter = MutableStateFlow(0L)
  private val timesPassed = AtomicLong()

  /**
   * Moves with every change the core reports, an account change and a time the screens show
   * passing. Only for readers of what no revision counts; the others follow [conversation] or
   * [shared].
   */
  val any: StateFlow<Long> = counter

  /**
   * Emits when collected and whenever what every screen may read moved (people, spaces, the
   * workspace with its custom emoji and stickers, transfers), or can't be told. One flow for every
   * collector: each collection follows the store on its own.
   */
  val shared: Flow<Unit> = any.movesOf(::sharedRevision)

  /**
   * Emits when collected and whenever what [conversationId]'s screen reads moved: its messages and
   * records, or what [shared] follows. A busy channel elsewhere moves nothing here.
   */
  fun conversation(conversationId: String): Flow<Unit> = any.movesOf { conversationRevision(conversationId) }

  /** Where [conversationId]'s screen stands now, without waiting; `null` when it can't be told. */
  fun conversationRevision(conversationId: String): ViewRevision? =
    conversationRevisionOf(conversationId)?.let { ViewRevision(it.conversation, it.shared, timesPassed.get()) }

  /** Where what every screen may read stands now, without waiting; `null` when it can't be told. */
  fun sharedRevision(): ViewRevision? = sharedRevisionOf()?.let { ViewRevision(0uL, it, timesPassed.get()) }

  /** The core reported a change, or another account's core opened or closed: everybody looks again. */
  fun noteChanged() {
    counter.update { it + 1 }
  }

  /**
   * A time the screens show passed (a poll's closing): what they read changes without a write, so
   * every revision moves, then everybody looks again.
   */
  fun noteTimePassed() {
    timesPassed.incrementAndGet()
    noteChanged()
  }
}

/**
 * Where what a reader reads stands ([StoreChanges]): equal values mean nothing it reads changed in
 * between. The core's numbers are unique in the process, so a core opened again never repeats one.
 */
data class ViewRevision(
  /** Moves with the conversation's own messages and records; 0 for a reader of no conversation. */
  val conversation: ULong,
  /** Moves with what every screen may read. */
  val shared: ULong,
  /** Moves when a time the screens show passed ([StoreChanges.noteTimePassed]). */
  val timesPassed: Long,
)

/**
 * What a reader last read at, and whether a revision moved since (issue #2533). An unknown revision
 * (`null`) always counts as moved; a read that failed keeps nothing, so the next change reads again;
 * [forget] makes the next change read whatever the revision says. Safe to use from several threads.
 */
class RevisionMemo<R : Any> {
  private var maybeRead: R? = null
  private var forgets = 0L

  /**
   * The read to make at [maybeRevision], taken before reading: a write that lands during the read
   * moves the revision, and the next change reads again. `null` when what was read still stands.
   */
  @Synchronized
  fun readAt(maybeRevision: R?): Reading<R>? =
    if (maybeRevision != null && maybeRevision == maybeRead) null else Reading(maybeRevision, forgets)

  /** [reading] ended: kept when it read everything ([isRead]) and nobody asked to [forget] meanwhile. */
  @Synchronized
  fun settle(reading: Reading<R>, isRead: Boolean) {
    maybeRead = reading.maybeRevision.takeIf { isRead && reading.forgets == forgets }
  }

  /** The next change reads, also a read that runs now when it ends. */
  @Synchronized
  fun forget() {
    forgets += 1
    maybeRead = null
  }

  /** A read at [maybeRevision] ([readAt]). */
  class Reading<R : Any> internal constructor(val maybeRevision: R?, internal val forgets: Long)
}

/**
 * Emits at the first value of this flow and at every later one at which [revisionOf] moved since the
 * last emission, or can't be told (`null`). The revision is taken before the emission, so what the
 * collector reads is at least as new as it.
 */
fun <R : Any> Flow<*>.movesOf(revisionOf: () -> R?): Flow<Unit> = flow {
  val memo = RevisionMemo<R>()
  collect {
    val reading = memo.readAt(revisionOf()) ?: return@collect
    memo.settle(reading, isRead = true)
    emit(Unit)
  }
}
