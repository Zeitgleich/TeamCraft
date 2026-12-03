package de.zeitgleich.teamcraft.core

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.merge
import kotlinx.coroutines.flow.transform
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.launch

/** The least time between two values of [StoreChanges.paced]: about four reads a second at most. */
const val PACED_SPACING_MS = 250L

/**
 * The store's changes as each reader needs them (issue #2533): the one place that turns the core's
 * change reports into the streams the app follows.
 *
 * The core reports every committed write of the store as one change ([any]); a busy channel makes
 * that thirty a second. On each, one collector off the main thread asks the core once what moved
 * since its last look (`TeamCraft.viewMovesSince`, a getter over memory that never waits) and counts
 * it in a [ViewLedger]. [conversation], [shared] and [presence] are that ledger's versions: they
 * move only when what their readers read moved, and following them costs nothing when something
 * else changed. People's presence and custom status, which an active workspace changes all the
 * time, move only [presence]: a screen reads what shows them (names) then, not everything.
 *
 * What no version counts (calls, typing, link requests and other state the core keeps in memory)
 * follows [paced], every change at most every [PACED_SPACING_MS]; [any] is for the few readers that
 * need each change as it comes. A look the core can't answer (no core open, the engine stopped or
 * opening again) moves every version: the readers read, as on every change before.
 */
class StoreChanges(
  /** What moved in the open core since `since` (0, or the last answer's `at`); `null` when it can't tell. */
  private val movesSince: (since: ULong) -> ViewMoves?,
  /** Where the ledger looks, off the main thread for as long as the app runs. */
  scope: CoroutineScope,
) {
  private val counter = MutableStateFlow(0L)
  private val ledger = ViewLedger()

  /** Where the last look stood; only the ledger's collector reads and writes it. */
  private var lastAt = 0uL

  /**
   * Moves with every change the core reports, an account change and a time the screens show
   * passing. Only for readers that need each change as it comes; others follow [conversation],
   * [shared] or [paced].
   */
  val any: StateFlow<Long> = counter

  /**
   * Every change, for readers of what no version counts, at most one value per [PACED_SPACING_MS]:
   * the first at once, then the newest after the pause. A busy channel costs such a reader a few
   * reads a second instead of thirty.
   */
  val paced: Flow<Long> = any.transform { change ->
    emit(change)
    delay(PACED_SPACING_MS)
  }

  /**
   * Emits its version when collected and whenever what every screen may read moved (people, spaces,
   * the workspace with its custom emoji and stickers, transfers), or can't be told. Presence alone
   * doesn't move it.
   */
  val shared: StateFlow<Long> = ledger.shared

  /**
   * Emits its version when collected and whenever people's presence or custom status moved, or what
   * [shared] follows: for what shows them next to names.
   */
  val presence: StateFlow<Long> = ledger.presence

  init {
    // One look per change, conflated: a collector that falls behind looks once at the newest.
    scope.launch { counter.collect { look() } }
  }

  /**
   * Emits its version when collected and whenever what [conversationId]'s screen reads moved: its
   * messages and records, or what [shared] follows. A busy channel elsewhere moves nothing here. The
   * same flow for the same conversation.
   */
  fun conversation(conversationId: String): StateFlow<Long> = ledger.versionOf(conversationId)

  /**
   * What a pass over [conversationId] runs on ([de.zeitgleich.teamcraft.ui.runConversationPasses]):
   * the conversation's moves at once, and [paced] for what lives outside the store and for
   * [presence], whose moves are frequent and cheap to show a moment later.
   */
  fun conversationPasses(conversationId: String): Flow<Long> = merge(conversation(conversationId), paced)

  /** [conversation]'s version now, without waiting: taken before a pass reads. */
  fun conversationVersion(conversationId: String): Long = ledger.version(conversationId)

  /** The core reported a change, or another account's core opened or closed. */
  fun noteChanged() {
    counter.update { it + 1 }
  }

  /**
   * Everything the screens read may differ without a write the core reports: another account's core
   * opened or closed, or a time the screens show passed (a poll's closing). Every version moves.
   */
  fun noteEverythingMoved() {
    ledger.moveEverything()
    noteChanged()
  }

  /** One question to the core, counted in the ledger; the core's numbers are unique in the process. */
  private fun look() {
    val maybeMoves = movesSince(lastAt)
    if (maybeMoves == null) {
      ledger.moveEverything()
      return
    }
    lastAt = maybeMoves.at
    ledger.move(maybeMoves.isShared, maybeMoves.isPresence, maybeMoves.conversationIds)
  }
}

/**
 * One look's answer (`TeamCraft.viewMovesSince`): where the ledger stands now ([at], the next look
 * asks from there), whether what every screen may read moved (which covers presence), whether
 * people's presence or custom status moved, and the conversations that moved.
 */
data class ViewMoves(val at: ULong, val isShared: Boolean, val isPresence: Boolean, val conversationIds: List<String>)

/**
 * What moved, counted per scope since the app started ([StoreChanges]). Cumulative: a reader that
 * sees only the newest of several moves (a conflated flow) still finds its own moved, so a move of
 * one conversation and then another never loses the first. A conversation's version is its own
 * count plus the shared and the everything count; presence's is its count plus the same two. Each
 * count only grows, so a sum moves exactly when one of its counts did. Safe to use from several
 * threads.
 */
class ViewLedger {
  private val counts = HashMap<String, Long>()
  private val versions = HashMap<String, MutableStateFlow<Long>>()
  private var sharedCount = 0L
  private var presenceCount = 0L
  private var everythingCount = 0L
  private val sharedVersion = MutableStateFlow(0L)
  private val presenceVersion = MutableStateFlow(0L)

  /** What every screen may read: moves with the shared and the everything count. */
  val shared: StateFlow<Long> = sharedVersion

  /** People's presence and custom status: moves with its own, the shared and the everything count. */
  val presence: StateFlow<Long> = presenceVersion

  /** [conversationId]'s version as a flow, made on first use and kept: the same flow every time. */
  @Synchronized
  fun versionOf(conversationId: String): StateFlow<Long> =
    versions.getOrPut(conversationId) { MutableStateFlow(version(conversationId)) }

  /** [conversationId]'s version now. */
  @Synchronized
  fun version(conversationId: String): Long = (counts[conversationId] ?: 0L) + sharedCount + everythingCount

  /**
   * A look's answer: [conversationIds] moved, what every screen reads if [isShared], and people's
   * presence or custom status if [isPresence].
   */
  @Synchronized
  fun move(isShared: Boolean, isPresence: Boolean, conversationIds: List<String>) {
    for (conversationId in conversationIds) counts[conversationId] = (counts[conversationId] ?: 0L) + 1
    if (isPresence) presenceCount += 1
    if (isShared) {
      sharedCount += 1
      publishAll()
      return
    }
    for (conversationId in conversationIds) versions[conversationId]?.value = version(conversationId)
    if (isPresence) presenceVersion.value = presenceCount + sharedCount + everythingCount
  }

  /** Nothing can be told, or everything changed: every version moves. */
  @Synchronized
  fun moveEverything() {
    everythingCount += 1
    publishAll()
  }

  private fun publishAll() {
    sharedVersion.value = sharedCount + everythingCount
    presenceVersion.value = presenceCount + sharedCount + everythingCount
    for ((conversationId, version) in versions) version.value = version(conversationId)
  }
}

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
