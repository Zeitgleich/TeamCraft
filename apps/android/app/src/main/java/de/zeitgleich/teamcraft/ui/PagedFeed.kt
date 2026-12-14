package de.zeitgleich.teamcraft.ui

import de.zeitgleich.teamcraft.core.FeedRead
import de.zeitgleich.teamcraft.core.HistoryGap
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageTail
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock

/**
 * The part of a conversation a feed shows while the reader pages (issues #1058, #2618). At the
 * newest messages ([isAtNewest]) a reread is the newest [firstPage] again: a busy channel left open
 * (a log channel) made every reread longer by each new message, until reading fell so far behind
 * that new messages no longer showed (#2533). Away from them, the core reads the messages from the
 * oldest one shown to the newest, so a reread after a change keeps the rows the reader looks at;
 * [older] adds the next older page.
 *
 * A jump far back (a search hit, a link, a reply's original) reads a window: a page on each side of
 * the message, whatever the distance ([at]). While the window doesn't reach the newest messages
 * ([hasNewer]) a reread keeps both its ends, [newer] pages forward, and new messages don't show
 * in it: they are counted ([arrivals]) for the jump to the newest ([toNewest]). The window holds
 * at most [maxRows]: paging one way drops rows at the other end, so memory stays bounded however
 * far the reader scrolls. Reads run one at a time: a reread that started before a page can't drop
 * that page again.
 */
class PagedFeed(
  private val firstPage: Int,
  private val pageBack: Int,
  private val maxRows: Int,
  /** The message the feed opens at (a search hit, a link): its first read is the window around it. */
  private var maybeFocus: String? = null,
  /** `older` messages before `message` and `newer` after it, found however far back it is. */
  private val reach: suspend (message: String, older: Int, newer: Int) -> MessageTail? = { _, _, _ -> null },
  private val read: suspend (FeedRead) -> MessageTail?,
) {
  private val mutex = Mutex()
  private var maybeOldest: Message? = null
  private var maybeNewest: Message? = null

  /** How many messages the whole feed had when the window left the newest ones. */
  private var maybeTotalAtLeaving: Long? = null

  /**
   * Whether the reader is at the newest messages (the list at its end), set by the screen as the
   * list moves. Leaving it pages nothing; coming back drops the rows paged back to on the next
   * reread, as nobody looks at them. The end of a window that doesn't reach the newest messages
   * is not the newest.
   */
  @Volatile var isAtNewest: Boolean = true

  /** The window doesn't reach the newest messages: it pages forward, and offers the jump down. */
  @Volatile var hasNewer: Boolean = false
    private set

  /** Messages that arrived after the window left the newest ones (deletions taken off). */
  @Volatile var arrivals: Int = 0
    private set

  /**
   * The messages shown so far, read again (the newest [firstPage] at the newest messages). The
   * first read of a feed opened at a message is the window around it ([at]). A message that is no
   * row (or a failed read) opens at the newest page.
   */
  suspend fun reread(): MessageTail? = mutex.withLock {
    maybeFocus?.let { focus ->
      maybeFocus = null
      reachLocked(focus)?.let { return@withLock it }
    }
    if (isAtNewest && maybeNewest == null) maybeOldest = null
    load(older = if (maybeOldest == null) firstPage else 0, newer = 0)
  }

  /** The messages shown so far and the next older page; the reader is away from the newest now. */
  suspend fun older(): MessageTail? = mutex.withLock {
    isAtNewest = false
    load(older = pageBack, newer = 0)
  }

  /** The window and the next newer page; at the newest messages it follows them again. */
  suspend fun newer(): MessageTail? = mutex.withLock {
    if (maybeNewest == null) return@withLock null
    load(older = 0, newer = pageBack)
  }

  /**
   * The window around [message] (a reply's original, a reacted-to message not loaded): a page on
   * each side. Null when it is no row of the feed; the rows shown stay then.
   */
  suspend fun at(message: String): MessageTail? = mutex.withLock { reachLocked(message) }

  /** The newest page again, the window dropped: the jump to the newest messages. */
  suspend fun toNewest(): MessageTail? = mutex.withLock {
    maybeOldest = null
    maybeNewest = null
    isAtNewest = true
    load(older = firstPage, newer = 0)
  }

  private suspend fun reachLocked(message: String): MessageTail? {
    val tail = reach(message, pageBack, pageBack) ?: return null
    // Beyond the first page the reader is away from the newest messages, until the list says
    // it shows them.
    if (tail.hasNewer || tail.messages.size > firstPage) isAtNewest = false
    keepEnds(tail)
    return tail
  }

  private suspend fun load(older: Int, newer: Int): MessageTail? {
    val tail = read(FeedRead(maybeOldest, older, maybeNewest, newer, maxRows)) ?: return null
    keepEnds(tail)
    return tail
  }

  private fun keepEnds(tail: MessageTail) {
    maybeOldest = tail.messages.firstOrNull()
    maybeNewest = tail.messages.lastOrNull().takeIf { tail.hasNewer }
    hasNewer = maybeNewest != null
    if (!hasNewer) {
      maybeTotalAtLeaving = null
    } else if (maybeTotalAtLeaving == null) {
      maybeTotalAtLeaving = tail.total
    }
    arrivals = maybeTotalAtLeaving?.let { (tail.total - it).coerceIn(0, Int.MAX_VALUE.toLong()).toInt() } ?: 0
  }
}

/** What the core says of the history beyond what this device holds (`OlderHistory` in Rust). */
object ServerHistory {
  const val AVAILABLE = "available"
  const val LOADING = "loading"
  const val FAILED = "failed"
  const val COMPLETE = "complete"
}

/** What the top of a feed offers: the rows the store holds come first, then the server's. */
data class OlderState(val hasOlder: Boolean, val isLoading: Boolean, val isFailed: Boolean)

fun olderState(hasLocalOlder: Boolean, isReading: Boolean, serverHistory: String): OlderState = OlderState(
  hasOlder = hasLocalOlder || serverHistory == ServerHistory.AVAILABLE || serverHistory == ServerHistory.LOADING,
  isLoading = isReading || (!hasLocalOlder && serverHistory == ServerHistory.LOADING),
  isFailed = !hasLocalOlder && serverHistory == ServerHistory.FAILED,
)

/** Which side of a hole in the history a page is read from (`GapEdge` in Rust). */
object GapEdge {
  /** Its oldest messages, after the row before it: the reader reads down towards it. */
  const val OLDER = "older"

  /** Its newest messages, before the row after it: the reader reads up towards it. */
  const val NEWER = "newer"
}

/** A page of [gap] to ask the core for, read from [edge]. */
data class GapRequest(val gap: HistoryGap, val edge: String)

/**
 * The side of a hole at feed row [row] the reader comes from, with [topVisible] the topmost row on
 * screen (rows counted from the newest, as the reversed list holds them): from below the topmost
 * row the reader reads down towards it, so what arrives continues what they look at.
 */
fun gapEdge(row: Int, topVisible: Int): String = if (row < topVisible) GapEdge.OLDER else GapEdge.NEWER

/**
 * The hole a feed asks a page of (issue #1438, as web and desktop do): the first, oldest first, whose
 * row lies within [ahead] rows of those on screen ([bottomVisible] to [topVisible]); none while the
 * conversation's last request is on its way or failed (that waits for "Try again" or the next
 * connection). [gapRows] are the holes with their rows, counted from the newest.
 */
fun gapToFill(gapRows: List<Pair<Int, HistoryGap>>, bottomVisible: Int, topVisible: Int, ahead: Int): GapRequest? {
  val (row, gap) = gapRows
    .sortedByDescending { it.first }
    .firstOrNull { (candidate, _) -> candidate in (bottomVisible - ahead)..(topVisible + ahead) } ?: return null
  if (gap.status != ServerHistory.AVAILABLE) return null
  return GapRequest(gap, gapEdge(row, topVisible))
}
