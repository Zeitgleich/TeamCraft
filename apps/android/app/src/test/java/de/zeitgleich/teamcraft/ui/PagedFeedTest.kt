package de.zeitgleich.teamcraft.ui

import de.zeitgleich.teamcraft.core.FeedRead
import de.zeitgleich.teamcraft.core.HistoryGap
import de.zeitgleich.teamcraft.core.Message
import de.zeitgleich.teamcraft.core.MessageTail
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PagedFeedTest {
  @Test
  fun theServerIsOnlyAskedOnceTheStoreHasNoMoreRows() {
    assertEquals(
      OlderState(hasOlder = true, isLoading = false, isFailed = false),
      olderState(hasLocalOlder = true, isReading = false, serverHistory = ServerHistory.FAILED),
    )
    assertEquals(
      OlderState(hasOlder = true, isLoading = false, isFailed = false),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.AVAILABLE),
    )
    assertEquals(
      OlderState(hasOlder = true, isLoading = true, isFailed = false),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.LOADING),
    )
  }

  @Test
  fun aFailureShowsAndTheBeginningEndsThePaging() {
    assertEquals(
      OlderState(hasOlder = false, isLoading = false, isFailed = true),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.FAILED),
    )
    assertEquals(
      OlderState(hasOlder = false, isLoading = false, isFailed = false),
      olderState(hasLocalOlder = false, isReading = false, serverHistory = ServerHistory.COMPLETE),
    )
  }

  @Test
  fun theFirstReadAsksForTheNewestPage() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    assertEquals(listOf(null to 200), reads)
  }

  @Test
  fun rereadsAwayFromTheNewestKeepTheOldestRowShown() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message("5"), message("6"))
    }
    feed.reread()
    feed.isAtNewest = false
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 0), reads)
  }

  /** A busy channel left open: each reread at the newest messages stays one page long (#2533). */
  @Test
  fun rereadsAtTheNewestStayOnePage() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message("5"), message("6"))
    }
    repeat(3) { feed.reread() }
    assertEquals(listOf(null to 200, null to 200, null to 200), reads)
  }

  @Test
  fun backAtTheNewestThePagedBackRowsGo() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    feed.isAtNewest = false
    feed.older()
    feed.reread()
    feed.isAtNewest = true
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 100, "5" to 0, null to 200), reads)
  }

  @Test
  fun pagingBackStartsFromTheOldestRowAndMovesIt() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    var oldest = "5"
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message(oldest)).also { oldest = "1" }
    }
    feed.reread()
    feed.older()
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 100, "1" to 0), reads)
  }

  @Test
  fun aFailedReadKeepsTheAnchor() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    var fails = false
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      if (fails) null else tail(message("5"))
    }
    feed.reread()
    fails = true
    feed.older()
    fails = false
    feed.reread()
    assertEquals(listOf(null to 200, "5" to 100, "5" to 0), reads)
  }

  /** Issue #2618: a search hit or link far back reads a page on each side; rereads keep both ends. */
  @Test
  fun aFeedOpenedAtAMessageReadsTheWindowAroundItAndKeepsIt() = runBlocking {
    val reads = mutableListOf<FeedRead>()
    val reaches = mutableListOf<Triple<String, Int, Int>>()
    val window = tail(message("1"), message("2"), message("3"), hasNewer = true, total = 3_000)
    val feed = PagedFeed(
      firstPage = 200,
      pageBack = 100,
      maxRows = 600,
      maybeFocus = "2",
      reach = { message, older, newer ->
        reaches += Triple(message, older, newer)
        window
      },
    ) { read ->
      reads += read
      window.copy(total = 3_004)
    }
    assertEquals(window, feed.reread())
    assertEquals(listOf(Triple("2", 100, 100)), reaches)
    assertTrue("away from the newest", feed.hasNewer && !feed.isAtNewest)
    feed.isAtNewest = true // The list shows the window's end, which is not the newest.
    feed.reread()
    assertEquals(FeedRead(message("1"), 0, message("3"), 0, 600), reads.single())
    assertEquals("messages that came meanwhile are counted", 4, feed.arrivals)
  }

  @Test
  fun aWindowPagesForwardUntilItReachesTheNewest() = runBlocking {
    val reads = mutableListOf<FeedRead>()
    var next = tail(message("4"), message("5"), message("6"), hasNewer = true)
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600, maybeFocus = "5", reach = { _, _, _ -> next }) { read ->
      reads += read
      next
    }
    feed.reread()
    next = tail(message("4"), message("9"))
    feed.newer()
    assertEquals(FeedRead(message("4"), 0, message("6"), 100, 600), reads.last())
    assertFalse("the window reached the newest", feed.hasNewer)
    assertEquals(0, feed.arrivals)
    assertEquals("at the newest there is nothing to page to", null, feed.newer())
  }

  @Test
  fun theJumpToTheNewestDropsTheWindow() = runBlocking {
    val reads = mutableListOf<FeedRead>()
    val feed = PagedFeed(
      firstPage = 200,
      pageBack = 100,
      maxRows = 600,
      maybeFocus = "5",
      reach = { _, _, _ -> tail(message("5"), message("6"), hasNewer = true) },
    ) { read ->
      reads += read
      tail(message("90"))
    }
    feed.reread()
    feed.toNewest()
    assertEquals(FeedRead(null, 200, null, 0, 600), reads.single())
    assertFalse(feed.hasNewer)
    assertTrue(feed.isAtNewest)
  }

  /** Paging back past the most rows, the core dropped the newest: the feed keeps that end now. */
  @Test
  fun pagingBackPastTheMostRowsTurnsTheTailIntoAWindow() = runBlocking {
    val reads = mutableListOf<FeedRead>()
    var next = tail(message("5"))
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600) { read ->
      reads += read
      next
    }
    feed.reread()
    next = tail(message("1"), message("2"), hasNewer = true)
    feed.older()
    feed.reread()
    assertEquals(FeedRead(message("1"), 0, message("2"), 0, 600), reads.last())
    assertTrue(feed.hasNewer)
  }

  /** A reply's original that isn't loaded: the window around it; one that is gone keeps the rows. */
  @Test
  fun aMessageNotLoadedIsReachedAndAGoneOneKeepsTheRows() = runBlocking {
    val reads = mutableListOf<FeedRead>()
    val feed = PagedFeed(
      firstPage = 200,
      pageBack = 100,
      maxRows = 600,
      reach = { message, _, _ -> if (message == "2") tail(message("1"), message("2"), message("3"), hasNewer = true) else null },
    ) { read ->
      reads += read
      tail(message("90"))
    }
    feed.reread()
    assertEquals(null, feed.at("gone"))
    assertFalse(feed.hasNewer)
    feed.at("2")
    feed.reread()
    assertEquals(FeedRead(message("1"), 0, message("3"), 0, 600), reads.last())
  }

  /** A message that is no row of the feed (a thread reply, not on this device) opens at the end. */
  @Test
  fun aFocusThatIsNoRowOpensAtTheNewestPage() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600, maybeFocus = "42", reach = { _, _, _ -> null }) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    feed.reread()
    assertEquals(listOf(null to 200, null to 200), reads)
  }

  /** The message is among the newest: the feed stays at the newest, a reread is one page again. */
  @Test
  fun aFocusInTheFirstPageStaysAtTheNewest() = runBlocking {
    val reads = mutableListOf<Pair<String?, Int>>()
    val feed = PagedFeed(firstPage = 200, pageBack = 100, maxRows = 600, maybeFocus = "6", reach = { _, _, _ -> tail(message("5"), message("6")) }) { (maybeOldest, older) ->
      reads += maybeOldest?.id to older
      tail(message("5"))
    }
    feed.reread()
    feed.reread()
    assertEquals(listOf(null to 200), reads)
  }

  @Test
  fun aHoleNearTheScreenIsReadFromTheReadersSide() {
    // Rows counted from the newest: rows 10 to 20 are on screen.
    val below = HistoryGap(after = "3", index = 4, status = ServerHistory.AVAILABLE)
    assertEquals(GapRequest(below, GapEdge.OLDER), gapToFill(listOf(5 to below), bottomVisible = 10, topVisible = 20, ahead = 40))
    val above = below.copy(after = "7")
    assertEquals(GapRequest(above, GapEdge.NEWER), gapToFill(listOf(55 to above), bottomVisible = 10, topVisible = 20, ahead = 40))
    assertEquals("at the top of the screen", GapRequest(above, GapEdge.NEWER), gapToFill(listOf(20 to above), bottomVisible = 10, topVisible = 20, ahead = 40))
    assertEquals("too far", null, gapToFill(listOf(61 to above), bottomVisible = 10, topVisible = 20, ahead = 40))
  }

  @Test
  fun theOldestHoleNearByGoesFirstAndNoneWhileARequestIsOnItsWayOrFailed() {
    val older = HistoryGap(after = "3", index = 4, status = ServerHistory.AVAILABLE)
    val newer = older.copy(after = "9")
    assertEquals(GapRequest(older, GapEdge.NEWER), gapToFill(listOf(12 to newer, 30 to older), bottomVisible = 10, topVisible = 20, ahead = 40))
    for (status in listOf(ServerHistory.LOADING, ServerHistory.FAILED)) {
      assertEquals(null, gapToFill(listOf(15 to older.copy(status = status)), bottomVisible = 10, topVisible = 20, ahead = 40))
    }
  }

  private fun tail(vararg messages: Message, hasNewer: Boolean = false, total: Long = 0) =
    MessageTail(conversation = "c", messages = messages.toList(), hasOlder = true, hasNewer = hasNewer, total = total)

  private fun message(id: String) = Message(id = id, conversation = "c", author = "a", sentAt = id.toLong(), body = "text $id")
}
